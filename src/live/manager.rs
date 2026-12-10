//! Live View session manager binding `StreamKey` diff, `libmpv` cores, and `GlVideoTile`s.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

use crate::core::{
    Availability, Camera, Device, ResolvedQuality, RtspTransport, View, format_host_authority,
    percent_encode_userinfo, redact_url_userinfo,
};
use crate::diagnostics::DiagnosticsSnapshot;
use crate::live::reconnect::{StreamHealthTracker, StreamLifecycleState};
use crate::live::registry::{StreamKey, reconcile_desired_streams};
use crate::media::mpv::{MpvCore, MpvEndFileEvent, MpvLibrary, MpvRenderContext, RepaintPacer};
use crate::media::renderer::GlVideoTile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTuningProfile {
    pub cpu_cores: usize,
    pub decoder_threads_per_stream: usize,
    pub max_opens_per_tick: usize,
    pub repaint_interval_ms: u64,
}

impl CpuTuningProfile {
    /// Auto-tunes decoder threads, staggered stream open batch size, and UI repaint pacing
    /// based on logical CPU cores and active stream count.
    pub fn detect(stream_count: usize) -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Self::for_cores(cores, stream_count)
    }

    pub fn for_cores(cores: usize, stream_count: usize) -> Self {
        let cores = cores.max(1);
        let streams = stream_count.max(1);
        let decoder_threads_per_stream = if streams >= 9 {
            1
        } else if streams >= 5 {
            (cores / streams).clamp(1, 2)
        } else {
            (cores / streams).clamp(1, 4)
        };
        let max_opens_per_tick = (cores / 4).clamp(2, 4);
        let repaint_interval_ms = if streams >= 9 {
            if cores <= 4 { 40 } else { 33 }
        } else {
            16
        };
        Self {
            cpu_cores: cores,
            decoder_threads_per_stream,
            max_opens_per_tick,
            repaint_interval_ms,
        }
    }
}

struct PendingStreamOpen {
    key: StreamKey,
    owners: BTreeSet<u8>,
    raw_url: String,
    redacted_url: String,
    rtsp_transport: RtspTransport,
    decoder_threads: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotStatus {
    Empty,
    CameraUnavailable(String),
    BudgetExceeded,
    MediaLibraryMissing(String),
    Active(StreamKey),
}

#[derive(Debug, Clone)]
pub struct StreamDebugMetric {
    pub device_id: Uuid,
    pub channel_id: String,
    pub quality: ResolvedQuality,
    pub url: String,
    pub slots: Vec<u8>,
    pub state: String,
    pub hwdec: String,
    pub codec: String,
    pub resolution: String,
    pub fps: f64,
    pub bitrate_kbps: i64,
    pub frames_rendered: u64,
    pub connect_ms: Option<u64>,
}

struct LiveSession {
    // Field order matters: `render_ctx` MUST drop before `core`.
    render_ctx: MpvRenderContext,
    core: MpvCore,
    tile: GlVideoTile,
    owners: BTreeSet<u8>,
    health: StreamHealthTracker,
    redacted_url: String,
    rtsp_transport: RtspTransport,
    next_retry_at: Option<Instant>,
    opened_at: Instant,
    first_frame_ms: Option<u64>,
    frames_rendered: u64,
    frames_in_window: u64,
    window_started_at: Instant,
    fps: f64,
    bitrate_kbps: i64,
    video_codec: String,
    video_res: String,
    hwdec_current: String,
    cached_w: i64,
    cached_h: i64,
}

pub struct LiveManager {
    mpv_lib: Option<Arc<MpvLibrary>>,
    lib_error: Option<String>,
    sessions: HashMap<StreamKey, LiveSession>,
    pending_opens: VecDeque<PendingStreamOpen>,
    last_open_batch_at: Instant,
    pacer: Arc<RepaintPacer>,
    retry_attempts: HashMap<StreamKey, u32>,
    slot_statuses: HashMap<u8, SlotStatus>,
    started_at: Instant,
}

impl Default for LiveManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveManager {
    pub fn new() -> Self {
        let (mpv_lib, lib_error) = match MpvLibrary::load() {
            Ok(lib) => (Some(lib), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Self {
            mpv_lib,
            lib_error,
            sessions: HashMap::new(),
            pending_opens: VecDeque::new(),
            last_open_batch_at: Instant::now() - Duration::from_secs(1),
            pacer: Arc::new(RepaintPacer::new(33)),
            retry_attempts: HashMap::new(),
            slot_statuses: HashMap::new(),
            started_at: Instant::now(),
        }
    }

    pub fn lib_error(&self) -> Option<&str> {
        self.lib_error.as_deref()
    }

    pub fn active_stream_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn slot_status(&self, position: u8) -> SlotStatus {
        self.slot_statuses
            .get(&position)
            .cloned()
            .unwrap_or(SlotStatus::Empty)
    }

    pub fn session_state(&self, key: &StreamKey) -> Option<&StreamLifecycleState> {
        self.sessions.get(key).map(|s| &s.health.state)
    }

    pub fn session_texture_id(&self, key: &StreamKey) -> Option<egui::TextureId> {
        self.sessions.get(key).map(|s| s.tile.texture_id())
    }

    /// Returns `(resolution, fps, bitrate_kbps, hwdec)` for a live session.
    pub fn session_overlay_info(&self, key: &StreamKey) -> Option<(&str, f64, i64, &str)> {
        self.sessions.get(key).map(|s| {
            (
                s.video_res.as_str(),
                s.fps,
                s.bitrate_kbps,
                s.hwdec_current.as_str(),
            )
        })
    }

    pub fn diagnostics_snapshot(&self) -> DiagnosticsSnapshot {
        DiagnosticsSnapshot::from_states(self.sessions.values().map(|s| &s.health.state))
    }

    pub fn session_metrics(&self) -> Vec<StreamDebugMetric> {
        let mut list: Vec<StreamDebugMetric> = self
            .sessions
            .iter()
            .map(|(k, s)| StreamDebugMetric {
                device_id: k.device_id,
                channel_id: k.channel_id.clone(),
                quality: k.quality,
                url: s.redacted_url.clone(),
                slots: s.owners.iter().copied().collect(),
                state: s.health.state.label().to_string(),
                hwdec: s.hwdec_current.clone(),
                codec: s.video_codec.clone(),
                resolution: s.video_res.clone(),
                fps: s.fps,
                bitrate_kbps: s.bitrate_kbps,
                frames_rendered: s.frames_rendered,
                connect_ms: s.first_frame_ms,
            })
            .collect();
        list.sort_by_key(|m| m.slots.first().copied().unwrap_or(u8::MAX));
        list
    }

    fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    /// Reconciles active `mpv` sessions against `view` on the UI/GL thread.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_view(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        view: Option<&View>,
        fullscreen_slot: Option<u8>,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
        passwords: &HashMap<Uuid, SecretString>,
        rtsp_transport: RtspTransport,
        max_active_streams: usize,
    ) {
        let Some(view) = view else {
            self.stop_all();
            return;
        };

        self.slot_statuses.clear();
        let mut desired_slots: Vec<(u8, StreamKey)> = Vec::new();
        let mut resolved_urls: HashMap<StreamKey, (String, String)> = HashMap::new();

        for slot in &view.slots {
            if slot.position >= view.layout.count() {
                continue;
            }
            let Some(cam_id) = slot.camera_id else {
                self.slot_statuses.insert(slot.position, SlotStatus::Empty);
                continue;
            };
            let Some(cam) = cameras.get(&cam_id) else {
                self.slot_statuses.insert(
                    slot.position,
                    SlotStatus::CameraUnavailable("Camera not found".to_string()),
                );
                continue;
            };
            if cam.availability == Availability::Unavailable {
                self.slot_statuses.insert(
                    slot.position,
                    SlotStatus::CameraUnavailable(format!("{} (Unavailable)", cam.display_name())),
                );
                continue;
            }
            let Some(dev) = devices.get(&cam.device_id) else {
                self.slot_statuses.insert(
                    slot.position,
                    SlotStatus::CameraUnavailable("NVR missing".to_string()),
                );
                continue;
            };
            if !dev.enabled {
                self.slot_statuses.insert(
                    slot.position,
                    SlotStatus::CameraUnavailable(format!("{} (NVR disabled)", dev.name)),
                );
                continue;
            }

            let is_fullscreen = fullscreen_slot == Some(slot.position);
            let quality = slot.quality.resolve(view.layout, is_fullscreen);
            let key = StreamKey::live(dev.id, &cam.channel_id, quality);

            let Some(pw) = passwords.get(&dev.id) else {
                self.slot_statuses.insert(
                    slot.position,
                    SlotStatus::CameraUnavailable("Credentials missing".to_string()),
                );
                continue;
            };

            let raw_url = build_rtsp_url(dev, cam, quality, pw);
            let redacted = redact_url_userinfo(&raw_url);
            resolved_urls.insert(key.clone(), (raw_url, redacted));
            desired_slots.push((slot.position, key));
        }

        let active_keys: HashSet<StreamKey> = self.sessions.keys().cloned().collect();
        let plan = reconcile_desired_streams(&desired_slots, &active_keys, max_active_streams);
        tracing::info!(
            view_id = %view.id,
            view_name = %view.name,
            stop = plan.to_stop.len(),
            keep = plan.to_keep.len(),
            open = plan.to_open.len(),
            rejected = plan.budget_rejected.len(),
            "reconciled Live View streams"
        );

        for stop_key in plan.to_stop {
            self.retry_attempts.remove(&stop_key);
            if let Some(session) = self.sessions.remove(&stop_key) {
                Self::teardown_session_async(session);
            }
        }
        self.pending_opens.clear();

        let keep_count = plan.to_keep.len();
        for (keep_key, owners) in plan.to_keep {
            for pos in &owners {
                self.slot_statuses
                    .insert(*pos, SlotStatus::Active(keep_key.clone()));
            }
            if let Some(session) = self.sessions.get_mut(&keep_key) {
                session.owners = owners;
            }
        }

        for (rejected_key, owners) in plan.budget_rejected {
            let _ = rejected_key;
            for pos in owners {
                self.slot_statuses.insert(pos, SlotStatus::BudgetExceeded);
            }
        }

        if self.mpv_lib.is_none() {
            let err_msg = self
                .lib_error
                .clone()
                .unwrap_or_else(|| "libmpv not loaded".to_string());
            for (_, owners) in plan.to_open {
                for pos in owners {
                    self.slot_statuses
                        .insert(pos, SlotStatus::MediaLibraryMissing(err_msg.clone()));
                }
            }
            return;
        }

        let total_target_streams = keep_count + plan.to_open.len();
        let tuning = CpuTuningProfile::detect(total_target_streams);
        self.pacer.set_interval_ms(tuning.repaint_interval_ms);
        if !plan.to_open.is_empty() {
            tracing::info!(
                cpu_cores = tuning.cpu_cores,
                decoder_threads = tuning.decoder_threads_per_stream,
                batch_size = tuning.max_opens_per_tick,
                repaint_ms = tuning.repaint_interval_ms,
                streams = total_target_streams,
                "Live View CPU auto-tuning applied"
            );
        }

        for (open_key, owners) in plan.to_open {
            let Some((raw_url, redacted)) = resolved_urls.get(&open_key) else {
                continue;
            };
            for pos in &owners {
                self.slot_statuses
                    .insert(*pos, SlotStatus::Active(open_key.clone()));
            }
            self.pending_opens.push_back(PendingStreamOpen {
                key: open_key,
                owners,
                raw_url: raw_url.clone(),
                redacted_url: redacted.clone(),
                rtsp_transport,
                decoder_threads: tuning.decoder_threads_per_stream,
            });
        }

        self.open_pending_batch(ctx, frame, tuning.max_opens_per_tick);
    }

    fn open_pending_batch(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        max_batch: usize,
    ) {
        if self.pending_opens.is_empty() {
            return;
        }
        let Some(lib) = self.mpv_lib.clone() else {
            self.pending_opens.clear();
            return;
        };

        let count = max_batch.max(1).min(self.pending_opens.len());
        for _ in 0..count {
            let Some(pending) = self.pending_opens.pop_front() else {
                break;
            };
            if self.sessions.contains_key(&pending.key) {
                continue;
            }
            let prev_attempt = self.retry_attempts.get(&pending.key).copied().unwrap_or(0);
            match Self::open_session(
                ctx,
                frame,
                lib.clone(),
                &pending.raw_url,
                pending.redacted_url,
                pending.owners.clone(),
                pending.rtsp_transport,
                pending.decoder_threads,
                Arc::clone(&self.pacer),
                prev_attempt,
            ) {
                Ok(session) => {
                    self.sessions.insert(pending.key, session);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to initialize Live stream session");
                    for pos in pending.owners {
                        self.slot_statuses.insert(
                            pos,
                            SlotStatus::MediaLibraryMissing(format!("Stream init failed: {err}")),
                        );
                    }
                }
            }
        }

        self.last_open_batch_at = Instant::now();
        if !self.pending_opens.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(25));
        }
    }

    fn teardown_session_async(session: LiveSession) {
        // Drop GL render context and tile first on the active GL thread per libmpv contract,
        // then terminate `MpvCore` on a background thread so UI never stutters.
        let LiveSession {
            render_ctx,
            core,
            tile,
            ..
        } = session;
        drop(render_ctx);
        drop(tile);
        std::thread::spawn(move || {
            let _ = core.stop();
            drop(core);
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open_session(
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        lib: Arc<MpvLibrary>,
        raw_url: &str,
        redacted_url: String,
        owners: BTreeSet<u8>,
        rtsp_transport: RtspTransport,
        decoder_threads: usize,
        pacer: Arc<RepaintPacer>,
        initial_attempt: u32,
    ) -> Result<LiveSession, String> {
        let rtsp_tcp = rtsp_transport == RtspTransport::Tcp;
        let core = MpvCore::new_live(lib, rtsp_tcp, decoder_threads).map_err(|e| e.to_string())?;
        let render_ctx =
            MpvRenderContext::new_opengl_for_frame_paced(&core, frame, ctx.clone(), Some(pacer))
                .map_err(|e| e.to_string())?;

        let tile = GlVideoTile::new(frame, 640, 360).map_err(|e| e.to_string())?;
        let mut health = StreamHealthTracker::new();
        health.attempt = initial_attempt;
        let _gen = health.begin_connect();

        tracing::info!(url = %redacted_url, rtsp_tcp, attempt = initial_attempt, "opening Live stream");
        let mut next_retry_at = None;
        if let Err(err) = core.load_file(raw_url) {
            tracing::warn!(url = %redacted_url, error = %err, "Live stream loadfile failed");
            let delay = health.on_error(health.generation, false, err.to_string(), 0, 0.1);
            next_retry_at = delay.map(|d| Instant::now() + d);
        }

        let now = Instant::now();
        Ok(LiveSession {
            render_ctx,
            core,
            tile,
            owners,
            health,
            redacted_url,
            rtsp_transport,
            next_retry_at,
            opened_at: now,
            first_frame_ms: None,
            frames_rendered: 0,
            frames_in_window: 0,
            window_started_at: now,
            fps: 0.0,
            bitrate_kbps: 0,
            video_codec: "-".to_string(),
            video_res: "-".to_string(),
            hwdec_current: "pending".to_string(),
            cached_w: 0,
            cached_h: 0,
        })
    }

    /// Renders updated frames into FBOs, polls mpv end/error events, and returns keys due for reconnect.
    pub fn tick_and_render(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        tile_w: i32,
        tile_h: i32,
    ) -> Vec<StreamKey> {
        self.pacer.clear_scheduled();
        if !self.pending_opens.is_empty()
            && self.last_open_batch_at.elapsed() >= Duration::from_millis(25)
        {
            let total_est = self.sessions.len() + self.pending_opens.len();
            let tuning = CpuTuningProfile::detect(total_est);
            self.open_pending_batch(ctx, frame, tuning.max_opens_per_tick);
        }

        let now_ms = self.now_ms();
        let now_inst = Instant::now();
        let mut due_reconnect = Vec::new();

        for (key, session) in &mut self.sessions {
            if let Some(end_ev) = session.core.poll_end_file() {
                let reason = match end_ev {
                    MpvEndFileEvent::Eof => "stream ended".to_string(),
                    MpvEndFileEvent::Error(e) => format!("mpv error: {e}"),
                    MpvEndFileEvent::Other(code) => format!("stream stopped (code {code})"),
                };
                tracing::warn!(url = %session.redacted_url, reason = %reason, "Live stream ended/errored");
                if let Some(delay) = session.health.on_error(
                    session.health.generation,
                    false,
                    format!("{reason} ({})", session.redacted_url),
                    now_ms,
                    0.15,
                ) {
                    session.next_retry_at = Some(now_inst + delay);
                    self.retry_attempts
                        .insert(key.clone(), session.health.attempt);
                }
            }

            let _ = session
                .tile
                .ensure_size(frame, tile_w.max(64), tile_h.max(64));
            if session.render_ctx.take_needs_render() {
                if let Err(err) = session.tile.render(&session.render_ctx) {
                    let delay = session.health.on_error(
                        session.health.generation,
                        false,
                        format!("render error ({}): {err}", session.redacted_url),
                        now_ms,
                        0.1,
                    );
                    if let Some(d) = delay {
                        session.next_retry_at = Some(now_inst + d);
                        self.retry_attempts
                            .insert(key.clone(), session.health.attempt);
                    }
                } else {
                    let win_elapsed = session.window_started_at.elapsed();
                    let should_refresh_props = session.first_frame_ms.is_none()
                        || session.cached_w <= 0
                        || session.cached_h <= 0
                        || win_elapsed >= Duration::from_secs(5);

                    if should_refresh_props {
                        session.cached_w = session
                            .core
                            .get_property_i64("video-params/w")
                            .or_else(|| session.core.get_property_i64("width"))
                            .unwrap_or(0);
                        session.cached_h = session
                            .core
                            .get_property_i64("video-params/h")
                            .or_else(|| session.core.get_property_i64("height"))
                            .unwrap_or(0);
                    }

                    let vw = session.cached_w;
                    let vh = session.cached_h;
                    if vw > 0 && vh > 0 {
                        if should_refresh_props {
                            session.hwdec_current = session
                                .core
                                .get_property_string("hwdec-current")
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "none".to_string());
                        }
                        let hwdec = session.hwdec_current.clone();
                        session.frames_rendered += 1;
                        session.frames_in_window += 1;
                        if session.first_frame_ms.is_none() {
                            let ms = session.opened_at.elapsed().as_millis() as u64;
                            let codec = session
                                .core
                                .get_property_string("video-codec")
                                .or_else(|| session.core.get_property_string("video-format"))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "unknown".to_string());
                            session.first_frame_ms = Some(ms);
                            session.video_codec = codec.clone();
                            session.video_res = format!("{vw}x{vh}");
                            tracing::info!(
                                url = %session.redacted_url,
                                connect_ms = ms,
                                codec = %codec,
                                width = vw,
                                height = vh,
                                hwdec = %hwdec,
                                "Live stream first frame rendered"
                            );
                        } else if session.video_codec == "unknown"
                            && let Some(codec) = session
                                .core
                                .get_property_string("video-codec")
                                .or_else(|| session.core.get_property_string("video-format"))
                                .filter(|s| !s.is_empty())
                        {
                            session.video_codec = codec;
                        }
                        if win_elapsed >= Duration::from_secs(5) {
                            session.fps =
                                session.frames_in_window as f64 / win_elapsed.as_secs_f64();
                            if let Some(bps) = session.core.get_property_i64("video-bitrate") {
                                session.bitrate_kbps = bps / 1000;
                            }
                            if let Some(codec) = session
                                .core
                                .get_property_string("video-codec")
                                .filter(|s| !s.is_empty())
                            {
                                session.video_codec = codec;
                            }
                            session.video_res = format!("{vw}x{vh}");
                            session.frames_in_window = 0;
                            session.window_started_at = now_inst;
                        }
                        session.health.on_frame_presented(
                            session.health.generation,
                            now_ms,
                            &hwdec,
                        );
                        session.next_retry_at = None;
                        self.retry_attempts.remove(key);
                    }
                }
            } else {
                session.health.check_stale(now_ms);
            }

            if let Some(retry_at) = session.next_retry_at {
                if now_inst >= retry_at {
                    session.next_retry_at = None;
                    let _ = session.rtsp_transport;
                    let _ = session.health.begin_connect();
                    tracing::info!(url = %session.redacted_url, "reconnecting Live stream");
                    due_reconnect.push(key.clone());
                } else {
                    ctx.request_repaint_after(retry_at.saturating_duration_since(now_inst));
                }
            }
        }

        for key in &due_reconnect {
            if let Some(old) = self.sessions.remove(key) {
                Self::teardown_session_async(old);
            }
        }
        due_reconnect
    }

    pub fn stop_all(&mut self) {
        self.pending_opens.clear();
        for (_, session) in self.sessions.drain() {
            Self::teardown_session_async(session);
        }
        self.retry_attempts.clear();
        self.slot_statuses.clear();
    }
}

impl Drop for LiveManager {
    fn drop(&mut self) {
        self.pending_opens.clear();
        for (_, session) in self.sessions.drain() {
            let _ = session.core.stop();
        }
    }
}

pub fn build_rtsp_url(
    device: &Device,
    camera: &Camera,
    quality: ResolvedQuality,
    password: &SecretString,
) -> String {
    let stream_id = match quality {
        ResolvedQuality::Main => camera
            .main_stream_id
            .clone()
            .unwrap_or_else(|| format!("{}01", camera.channel_id)),
        ResolvedQuality::Sub => camera
            .sub_stream_id
            .clone()
            .or_else(|| camera.main_stream_id.clone())
            .unwrap_or_else(|| format!("{}02", camera.channel_id)),
    };

    let user = percent_encode_userinfo(&device.username);
    let pass = percent_encode_userinfo(password.expose_secret());
    let host_part = format_host_authority(&device.host);

    format!(
        "rtsp://{user}:{pass}@{host_part}:{}/Streaming/channels/{stream_id}",
        device.rtsp_port
    )
}

#[cfg(test)]
mod tests {
    use super::CpuTuningProfile;

    #[test]
    fn cpu_tuning_profile_scales_threads_and_pacing_by_cores_and_streams() {
        let grid16_8cores = CpuTuningProfile::for_cores(8, 16);
        assert_eq!(grid16_8cores.decoder_threads_per_stream, 1);
        assert_eq!(grid16_8cores.max_opens_per_tick, 2);
        assert_eq!(grid16_8cores.repaint_interval_ms, 33);

        let grid16_4cores = CpuTuningProfile::for_cores(4, 16);
        assert_eq!(grid16_4cores.decoder_threads_per_stream, 1);
        assert_eq!(grid16_4cores.repaint_interval_ms, 40);

        let single_8cores = CpuTuningProfile::for_cores(8, 1);
        assert_eq!(single_8cores.decoder_threads_per_stream, 4);
        assert_eq!(single_8cores.repaint_interval_ms, 16);
    }
}
