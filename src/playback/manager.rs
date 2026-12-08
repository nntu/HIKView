//! Single-camera Playback session manager with debounced latest-wins seek.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui;
use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

use crate::core::{
    Camera, Device, RtspTransport, format_host_authority, percent_encode_userinfo,
    redact_url_userinfo,
};
use crate::media::mpv::{MpvCore, MpvEndFileEvent, MpvLibrary, MpvRenderContext};
use crate::media::renderer::GlVideoTile;
use crate::playback::timeline::{LocalDayWindow, SeekResolution};
use crate::providers::isapi::RecordingSegment;

const SEEK_DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Searching,
    NoRecording,
    SearchFailed(String),
    Connecting,
    Playing {
        hwdec: String,
        paused: bool,
    },
    Gap {
        next_segment_start: Option<DateTime<Utc>>,
    },
    Ended,
}

impl PlaybackState {
    pub fn label(&self) -> String {
        match self {
            Self::Idle => "Idle".to_string(),
            Self::Searching => "Searching...".to_string(),
            Self::NoRecording => "NoRecording".to_string(),
            Self::SearchFailed(e) => format!("SearchFailed: {e}"),
            Self::Connecting => "Connecting...".to_string(),
            Self::Playing { hwdec, paused } => {
                if *paused {
                    format!("Paused ({hwdec})")
                } else {
                    format!("Playing ({hwdec})")
                }
            }
            Self::Gap { .. } => "Gap (No recording at timestamp)".to_string(),
            Self::Ended => "Ended".to_string(),
        }
    }
}

struct ActivePlaybackSession {
    // Field order matters: `render_ctx` MUST drop before `core`.
    render_ctx: MpvRenderContext,
    core: MpvCore,
    tile: GlVideoTile,
    redacted_url: String,
    paused: bool,
}

pub struct PlaybackManager {
    mpv_lib: Option<Arc<MpvLibrary>>,
    lib_error: Option<String>,
    session: Option<ActivePlaybackSession>,
    pub state: PlaybackState,
    pub camera_id: Option<Uuid>,
    pub seek_generation: u64,
    pub segments: Vec<RecordingSegment>,
    pub current_target_utc: Option<DateTime<Utc>>,
    pending_seek: Option<(DateTime<Utc>, Instant, u64)>,
}

impl Default for PlaybackManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackManager {
    pub fn new() -> Self {
        let (mpv_lib, lib_error) = match MpvLibrary::load() {
            Ok(lib) => (Some(lib), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Self {
            mpv_lib,
            lib_error,
            session: None,
            state: PlaybackState::Idle,
            camera_id: None,
            seek_generation: 0,
            segments: Vec::new(),
            current_target_utc: None,
            pending_seek: None,
        }
    }

    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.session.as_ref().map(|s| s.tile.texture_id())
    }

    pub fn redacted_url(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.redacted_url.as_str())
    }

    pub fn begin_search(&mut self, camera_id: Uuid) -> u64 {
        self.stop();
        self.camera_id = Some(camera_id);
        self.seek_generation += 1;
        self.segments.clear();
        self.state = PlaybackState::Searching;
        self.seek_generation
    }

    pub fn apply_search_error(&mut self, generation: u64, err: String) {
        if generation != self.seek_generation {
            return;
        }
        self.state = PlaybackState::SearchFailed(err);
    }

    pub fn apply_search_results(
        &mut self,
        generation: u64,
        segments: Vec<RecordingSegment>,
        window: &LocalDayWindow,
    ) {
        if generation != self.seek_generation {
            return;
        }
        self.segments = segments;
        if self.segments.is_empty() {
            self.state = PlaybackState::NoRecording;
            self.current_target_utc = None;
        } else {
            let first_start = self.segments[0].start_utc.max(window.start_utc);
            self.queue_seek(first_start);
        }
    }

    /// Queues a debounced latest-wins seek request.
    pub fn queue_seek(&mut self, target_utc: DateTime<Utc>) {
        self.seek_generation += 1;
        self.current_target_utc = Some(target_utc);
        self.pending_seek = Some((
            target_utc,
            Instant::now() + SEEK_DEBOUNCE,
            self.seek_generation,
        ));
    }

    pub fn toggle_pause(&mut self) {
        if let Some(session) = &mut self.session {
            session.paused = !session.paused;
            let val = if session.paused { "yes" } else { "no" };
            let _ = session.core.set_option_string("pause", val);
            if let PlaybackState::Playing { hwdec, .. } = &self.state {
                self.state = PlaybackState::Playing {
                    hwdec: hwdec.clone(),
                    paused: session.paused,
                };
            }
        }
    }

    pub fn has_due_seek(&self) -> bool {
        self.pending_seek
            .is_some_and(|(_, ready_at, _)| Instant::now() >= ready_at)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tick_and_render(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        window: Option<&LocalDayWindow>,
        device: Option<&Device>,
        camera: Option<&Camera>,
        password: Option<&SecretString>,
        rtsp_transport: RtspTransport,
        view_w: i32,
        view_h: i32,
    ) {
        if let Some((target_utc, ready_at, seek_gen)) = self.pending_seek {
            let now = Instant::now();
            if now >= ready_at {
                self.pending_seek = None;
                if seek_gen == self.seek_generation
                    && let (Some(win), Some(dev), Some(cam), Some(pw)) =
                        (window, device, camera, password)
                {
                    self.execute_seek(ctx, frame, win, dev, cam, pw, target_utc, rtsp_transport);
                }
            } else {
                ctx.request_repaint_after(ready_at.saturating_duration_since(now));
            }
        }

        if let Some(session) = &mut self.session {
            let mut ended_or_errored = false;
            if let Some(end_ev) = session.core.poll_end_file() {
                match end_ev {
                    MpvEndFileEvent::Eof => {
                        tracing::info!(url = %session.redacted_url, "Playback reached EOF");
                        self.state = PlaybackState::Ended;
                        ended_or_errored = true;
                    }
                    MpvEndFileEvent::Error(err) => {
                        tracing::warn!(url = %session.redacted_url, error = %err, "Playback stream error");
                        self.state = PlaybackState::SearchFailed(err);
                        ended_or_errored = true;
                    }
                    MpvEndFileEvent::Other(_) => {}
                }
            }
            let _ = session
                .tile
                .ensure_size(frame, view_w.max(64), view_h.max(64));
            if session.render_ctx.take_needs_render()
                && session.tile.render(&session.render_ctx).is_ok()
                && !ended_or_errored
            {
                let vw = session
                    .core
                    .get_property_i64("video-params/w")
                    .or_else(|| session.core.get_property_i64("width"))
                    .unwrap_or(0);
                let vh = session
                    .core
                    .get_property_i64("video-params/h")
                    .or_else(|| session.core.get_property_i64("height"))
                    .unwrap_or(0);
                if vw > 0 && vh > 0 {
                    let hwdec = session
                        .core
                        .get_property_string("hwdec-current")
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "none".to_string());
                    self.state = PlaybackState::Playing {
                        hwdec,
                        paused: session.paused,
                    };
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_seek(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        window: &LocalDayWindow,
        device: &Device,
        camera: &Camera,
        password: &SecretString,
        target_utc: DateTime<Utc>,
        rtsp_transport: RtspTransport,
    ) {
        match window.resolve_seek(target_utc, &self.segments) {
            SeekResolution::NoRecording => {
                self.stop_session_only();
                self.state = PlaybackState::NoRecording;
            }
            SeekResolution::Gap { next_segment, .. } => {
                self.stop_session_only();
                self.state = PlaybackState::Gap {
                    next_segment_start: next_segment.map(|s| s.start_utc),
                };
            }
            SeekResolution::InSegment {
                target_utc,
                segment,
            } => {
                let Some(lib) = self.mpv_lib.clone() else {
                    self.state = PlaybackState::SearchFailed(
                        self.lib_error
                            .clone()
                            .unwrap_or_else(|| "libmpv unavailable".to_string()),
                    );
                    return;
                };

                self.stop_session_only();
                let raw_url = build_playback_rtsp_url(
                    device,
                    camera,
                    &segment,
                    target_utc,
                    segment.end_utc,
                    password,
                );
                let redacted_url = redact_url_userinfo(&raw_url);

                let rtsp_tcp = rtsp_transport == RtspTransport::Tcp;
                let Ok(core) = MpvCore::new(lib, rtsp_tcp) else {
                    self.state = PlaybackState::SearchFailed("Failed to init mpv".to_string());
                    return;
                };
                let Ok(render_ctx) =
                    MpvRenderContext::new_opengl_for_frame(&core, frame, ctx.clone())
                else {
                    self.state =
                        PlaybackState::SearchFailed("Failed to create GL context".to_string());
                    return;
                };
                let Ok(tile) = GlVideoTile::new(frame, 1280, 720) else {
                    self.state = PlaybackState::SearchFailed("Failed to create GL FBO".to_string());
                    return;
                };

                tracing::info!(url = %redacted_url, %target_utc, "opening Playback stream");
                if let Err(err) = core.load_file(&raw_url) {
                    tracing::warn!(url = %redacted_url, error = %err, "Playback loadfile failed");
                    self.state = PlaybackState::SearchFailed(format!("loadfile failed: {err}"));
                    return;
                }

                self.state = PlaybackState::Connecting;
                self.session = Some(ActivePlaybackSession {
                    render_ctx,
                    core,
                    tile,
                    redacted_url,
                    paused: false,
                });
            }
        }
    }

    fn stop_session_only(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.core.stop();
        }
    }

    pub fn stop(&mut self) {
        self.pending_seek = None;
        self.stop_session_only();
        self.state = PlaybackState::Idle;
    }
}

impl Drop for PlaybackManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Builds a credential-bearing RTSP playback URI using the ISAPI-validated `playback_uri` when present.
pub fn build_playback_rtsp_url(
    device: &Device,
    camera: &Camera,
    segment: &RecordingSegment,
    start_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
    password: &SecretString,
) -> String {
    let user = percent_encode_userinfo(&device.username);
    let pass = percent_encode_userinfo(password.expose_secret());
    let start_param = start_utc.format("%Y%m%dT%H%M%SZ");
    let end_param = end_utc.format("%Y%m%dT%H%M%SZ");

    if let Some(uri) = &segment.playback_uri
        && let Some(scheme_pos) = uri.find("://")
    {
        let scheme = &uri[..scheme_pos + 3];
        let rest = &uri[scheme_pos + 3..];
        let without_userinfo = rest.rsplit('@').next().unwrap_or(rest);
        let base = without_userinfo
            .split('?')
            .next()
            .unwrap_or(without_userinfo);
        return format!("{scheme}{user}:{pass}@{base}?starttime={start_param}&endtime={end_param}");
    }

    let track_id = if !segment.track_id.is_empty() {
        segment.track_id.clone()
    } else {
        camera
            .main_stream_id
            .clone()
            .unwrap_or_else(|| format!("{}01", camera.channel_id))
    };

    let host_part = format_host_authority(&device.host);

    format!(
        "rtsp://{user}:{pass}@{host_part}:{}/Streaming/tracks/{track_id}?starttime={start_param}&endtime={end_param}",
        device.rtsp_port
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounced_latest_wins_seek_supersedes_earlier_generation() {
        let mut mgr = PlaybackManager::new();
        let cam = Uuid::new_v4();
        let g0 = mgr.begin_search(cam);
        let t1 = Utc::now();
        let t2 = t1 + chrono::Duration::minutes(5);
        mgr.queue_seek(t1);
        let g1 = mgr.seek_generation;
        mgr.queue_seek(t2);
        let g2 = mgr.seek_generation;

        assert!(g2 > g1 && g1 > g0);
        assert_eq!(mgr.current_target_utc, Some(t2));
        // Stale search error for g0 must be ignored
        mgr.apply_search_error(g0, "stale".to_string());
        assert_eq!(mgr.state, PlaybackState::Searching);
    }
}
