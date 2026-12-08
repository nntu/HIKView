//! G0 Technical POC: `eframe`/`egui` (`glow`) + `libmpv` OpenGL Render API.
//!
//! Features:
//! - Runtime RTSP credential & URL input (no hardcoded passwords; redacted logs)
//! - Configurable stream count (`1 / 4 / 9 / 16 / 25`) and `Sub` / `Main` profile
//! - Per-tile `hwdec-current`, codec, resolution, FPS & frame update diagnostics
//! - File + console + in-app diagnostic logging (`media_poc.log`)
//! - Clean GL render-context + mpv teardown on stop/exit

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui;
use eframe::glow::{self, HasContext};
use hikview::core::{percent_encode_userinfo, redact_url_userinfo};
use hikview::media::mpv::{MpvCore, MpvEndFileEvent, MpvLibrary, MpvRenderContext};
use hikview::media::renderer::GlVideoTile;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::MakeWriter;

const MAX_UI_LOGS: usize = 200;

struct DualWriter {
    file: Option<Mutex<std::fs::File>>,
}

impl<'a> MakeWriter<'a> for DualWriter {
    type Writer = DualWriterGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        DualWriterGuard {
            file: self.file.as_ref(),
        }
    }
}

struct DualWriterGuard<'a> {
    file: Option<&'a Mutex<std::fs::File>>,
}

impl Write for DualWriterGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Some(m) = self.file
            && let Ok(mut f) = m.lock()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

fn resolve_log_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join("media_poc.log");
    }
    PathBuf::from("media_poc.log")
}

fn init_poc_logging() -> PathBuf {
    let log_path = resolve_log_path();
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()
        .map(Mutex::new);

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("hikview=debug,media_poc=debug,info"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(DualWriter { file })
        .try_init();

    log_path
}

struct StreamSlot {
    // Field order matters: `render_ctx` MUST drop before `core`, and both before `tile`
    // if `tile` is dropped on the GL thread.
    render_ctx: MpvRenderContext,
    core: MpvCore,
    tile: GlVideoTile,
    label: String,
    safe_url: String,
    started_at: Instant,
    first_frame_logged: bool,
    hwdec_current: String,
    video_codec: String,
    video_res: String,
    fps_estimate: f64,
    frames_rendered: u64,
    frames_in_window: u64,
    window_started_at: Instant,
    last_frame_at: Option<Instant>,
    last_event: String,
}

struct MediaPocApp {
    mpv_lib: Option<Arc<MpvLibrary>>,
    lib_error: Option<String>,
    log_path: PathBuf,
    gl_info_logged: bool,
    gl_summary: String,
    host: String,
    rtsp_port: String,
    username: String,
    password: String,
    channel_start: u32,
    stream_count: usize,
    use_sub_stream: bool,
    rtsp_tcp: bool,
    slots: Vec<StreamSlot>,
    status_line: String,
    pending_start: bool,
    show_logs: bool,
    ui_logs: VecDeque<String>,
}

impl MediaPocApp {
    fn new(log_path: PathBuf) -> Self {
        let (mpv_lib, lib_error) = match MpvLibrary::load() {
            Ok(lib) => {
                tracing::info!("libmpv loaded successfully for media_poc");
                (Some(lib), None)
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to load libmpv for media_poc");
                (None, Some(err.to_string()))
            }
        };
        let mut app = Self {
            mpv_lib,
            lib_error: lib_error.clone(),
            log_path: log_path.clone(),
            gl_info_logged: false,
            gl_summary: "GL: pending".to_string(),
            host: "192.168.1.64".to_string(),
            rtsp_port: "554".to_string(),
            username: "admin".to_string(),
            password: String::new(),
            channel_start: 1,
            stream_count: 1,
            use_sub_stream: true,
            rtsp_tcp: true,
            slots: Vec::new(),
            status_line: "Idle — enter NVR credentials at runtime and click Start".to_string(),
            pending_start: false,
            show_logs: true,
            ui_logs: VecDeque::with_capacity(MAX_UI_LOGS),
        };
        app.push_log(format!("Log file: {}", log_path.display()));
        if let Some(err) = lib_error {
            app.push_log(format!("ERROR libmpv: {err}"));
        } else {
            app.push_log("libmpv loaded OK".to_string());
        }
        app
    }

    fn push_log(&mut self, msg: String) {
        let ts = Local::now().format("%H:%M:%S%.3f");
        if self.ui_logs.len() >= MAX_UI_LOGS {
            self.ui_logs.pop_front();
        }
        self.ui_logs.push_back(format!("[{ts}] {msg}"));
    }

    fn build_rtsp_url(&self, channel_idx: u32) -> String {
        let stream_num = if self.use_sub_stream { 2 } else { 1 };
        let stream_id = channel_idx * 100 + stream_num;
        let port = self.rtsp_port.trim();
        let host = self.host.trim();
        if self.username.is_empty() {
            format!("rtsp://{host}:{port}/Streaming/channels/{stream_id}")
        } else {
            let user = percent_encode_userinfo(&self.username);
            let pass = percent_encode_userinfo(&self.password);
            format!("rtsp://{user}:{pass}@{host}:{port}/Streaming/channels/{stream_id}")
        }
    }

    fn start_streams(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.stop_streams();
        let Some(lib) = self.mpv_lib.as_ref().map(Arc::clone) else {
            self.status_line = self
                .lib_error
                .clone()
                .unwrap_or_else(|| "libmpv unavailable".to_string());
            return;
        };

        tracing::info!(
            stream_count = self.stream_count,
            start_channel = self.channel_start,
            profile = if self.use_sub_stream { "Sub" } else { "Main" },
            rtsp_tcp = self.rtsp_tcp,
            "Starting POC streams"
        );
        self.push_log(format!(
            "Starting {} stream(s) from Ch {} ({}, {})",
            self.stream_count,
            self.channel_start,
            if self.use_sub_stream { "Sub" } else { "Main" },
            if self.rtsp_tcp { "TCP" } else { "UDP" }
        ));

        for idx in 0..self.stream_count {
            let ch = self.channel_start + idx as u32;
            let url = self.build_rtsp_url(ch);
            let safe_url = redact_url_userinfo(&url);

            let core = match MpvCore::new(Arc::clone(&lib), self.rtsp_tcp) {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("Failed creating mpv core #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            let render_ctx = match MpvRenderContext::new_opengl_for_frame(&core, frame, ctx.clone())
            {
                Ok(rc) => rc,
                Err(e) => {
                    let msg = format!("Failed creating GL render context #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            let tile = match GlVideoTile::new(frame, 640, 360) {
                Ok(t) => t,
                Err(e) => {
                    let msg = format!("Failed creating GL FBO tile #{idx}: {e}");
                    tracing::error!("{msg}");
                    self.push_log(msg.clone());
                    self.status_line = msg;
                    break;
                }
            };

            if let Err(e) = core.load_file(&url) {
                tracing::warn!(slot = idx, url = %safe_url, error = %e, "loadfile failed");
                self.push_log(format!("Slot {idx} loadfile failed ({safe_url}): {e}"));
                self.status_line = format!("loadfile failed ({safe_url}): {e}");
                break;
            }

            let now = Instant::now();
            tracing::info!(slot = idx, url = %safe_url, "started POC stream");
            self.push_log(format!("Slot {idx} connecting -> {safe_url}"));
            self.slots.push(StreamSlot {
                render_ctx,
                core,
                tile,
                label: format!(
                    "Ch {ch} ({})",
                    if self.use_sub_stream { "Sub" } else { "Main" }
                ),
                safe_url,
                started_at: now,
                first_frame_logged: false,
                hwdec_current: "pending".to_string(),
                video_codec: "-".to_string(),
                video_res: "-".to_string(),
                fps_estimate: 0.0,
                frames_rendered: 0,
                frames_in_window: 0,
                window_started_at: now,
                last_frame_at: None,
                last_event: "Connecting".to_string(),
            });
        }

        if !self.slots.is_empty() {
            self.status_line = format!("Running {} stream(s)", self.slots.len());
        }
    }

    fn stop_streams(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        for (idx, slot) in self.slots.iter().enumerate() {
            tracing::info!(
                slot = idx,
                url = %slot.safe_url,
                frames_rendered = slot.frames_rendered,
                hwdec = %slot.hwdec_current,
                codec = %slot.video_codec,
                res = %slot.video_res,
                "stopping POC stream"
            );
            let _ = slot.core.stop();
        }
        self.push_log(format!("Stopped {} stream(s)", self.slots.len()));
        self.slots.clear();
        self.status_line = "Stopped all streams cleanly".to_string();
    }
}

impl eframe::App for MediaPocApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if !self.gl_info_logged
            && let Some(gl) = frame.gl()
        {
            // SAFETY: Active GL thread in eframe `ui()`.
            let (vendor, renderer, version) = unsafe {
                (
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION),
                )
            };
            self.gl_summary = format!("GL: {vendor} | {renderer} | {version}");
            tracing::info!(vendor = %vendor, renderer = %renderer, version = %version, "OpenGL context initialized");
            self.push_log(self.gl_summary.clone());
            self.gl_info_logged = true;
        }

        if self.pending_start {
            self.pending_start = false;
            self.start_streams(&ctx, frame);
        }

        egui::Panel::top("poc_controls").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Host:");
                ui.add(egui::TextEdit::singleline(&mut self.host).desired_width(120.0));
                ui.label("Port:");
                ui.add(egui::TextEdit::singleline(&mut self.rtsp_port).desired_width(45.0));
                ui.label("User:");
                ui.add(egui::TextEdit::singleline(&mut self.username).desired_width(80.0));
                ui.label("Pass:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(90.0),
                );
                ui.label("Start Ch:");
                ui.add(egui::DragValue::new(&mut self.channel_start).range(1..=128));
                ui.label("Streams:");
                for &n in &[1_usize, 4, 9, 16, 25] {
                    ui.selectable_value(&mut self.stream_count, n, format!("{n}"));
                }
                ui.checkbox(&mut self.use_sub_stream, "Sub");
                ui.checkbox(&mut self.rtsp_tcp, "RTSP TCP");

                if ui.button("Start").clicked() {
                    self.pending_start = true;
                }
                if ui.button("Stop").clicked() {
                    self.stop_streams();
                }
                ui.checkbox(&mut self.show_logs, "Logs");
            });
            ui.horizontal(|ui| {
                ui.label(&self.status_line);
                ui.separator();
                ui.small(&self.gl_summary);
            });
            if let Some(err) = &self.lib_error {
                ui.colored_label(egui::Color32::RED, err);
            }
        });

        if self.show_logs {
            egui::Panel::bottom("poc_logs_panel")
                .resizable(true)
                .default_size(140.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Diagnostic Logs");
                        ui.small(format!("({})", self.log_path.display()));
                        if ui.small_button("Clear").clicked() {
                            self.ui_logs.clear();
                        }
                    });
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &self.ui_logs {
                                ui.monospace(line);
                            }
                        });
                });
        }

        let mut pending_logs: Vec<String> = Vec::new();

        egui::CentralPanel::default().show(ui, |ui| {
            if self.slots.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        "No active streams. Configure RTSP credentials above and click Start.",
                    );
                });
                return;
            }

            let count = self.slots.len();
            let cols = (count as f32).sqrt().ceil() as usize;
            let rows = count.div_ceil(cols);
            let avail = ui.available_size();
            let tile_w = (avail.x / cols as f32 - 6.0).max(64.0);
            let tile_h = (avail.y / rows as f32 - 6.0).max(64.0);

            egui::Grid::new("poc_video_grid")
                .spacing([4.0, 4.0])
                .show(ui, |ui| {
                    for (idx, slot) in self.slots.iter_mut().enumerate() {
                        if let Some(end_ev) = slot.core.poll_end_file() {
                            let ev_str = match end_ev {
                                MpvEndFileEvent::Eof => "EOF".to_string(),
                                MpvEndFileEvent::Error(e) => format!("Error: {e}"),
                                MpvEndFileEvent::Other(code) => format!("End({code})"),
                            };
                            slot.last_event = ev_str.clone();
                            tracing::warn!(slot = idx, url = %slot.safe_url, event = %ev_str, "mpv END_FILE");
                            pending_logs.push(format!("Slot {idx} END_FILE: {ev_str}"));
                        }

                        let _ = slot.tile.ensure_size(frame, tile_w as i32, tile_h as i32);
                        if slot.render_ctx.take_needs_render() {
                            if let Err(e) = slot.tile.render(&slot.render_ctx) {
                                tracing::warn!(slot = idx, error = %e, "render_to_fbo failed");
                                pending_logs.push(format!("Slot {idx} render failed: {e}"));
                            } else {
                                slot.frames_rendered += 1;
                                slot.frames_in_window += 1;
                                slot.last_frame_at = Some(Instant::now());
                                if let Some(hw) = slot.core.get_property_string("hwdec-current")
                                    && hw != slot.hwdec_current
                                {
                                    tracing::info!(slot = idx, hwdec = %hw, "hwdec-current updated");
                                    pending_logs.push(format!("Slot {idx} hwdec-current = {hw}"));
                                    slot.hwdec_current = hw;
                                }
                                if !slot.first_frame_logged {
                                    let connect_ms = slot.started_at.elapsed().as_millis();
                                    let codec = slot
                                        .core
                                        .get_property_string("video-codec")
                                        .unwrap_or_else(|| "unknown".to_string());
                                    let w = slot.core.get_property_i64("width").unwrap_or(0);
                                    let h = slot.core.get_property_i64("height").unwrap_or(0);
                                    slot.video_codec = codec.clone();
                                    slot.video_res = format!("{w}x{h}");
                                    slot.last_event = "Playing".to_string();
                                    slot.first_frame_logged = true;
                                    tracing::info!(
                                        slot = idx,
                                        connect_ms,
                                        codec = %codec,
                                        width = w,
                                        height = h,
                                        hwdec = %slot.hwdec_current,
                                        url = %slot.safe_url,
                                        "First video frame rendered"
                                    );
                                    pending_logs.push(format!(
                                        "Slot {idx} first frame in {connect_ms}ms | {w}x{h} | codec={codec} | hwdec={}",
                                        slot.hwdec_current
                                    ));
                                }
                            }
                        }

                        let elapsed_win = slot.window_started_at.elapsed();
                        if elapsed_win >= Duration::from_secs(5) {
                            slot.fps_estimate =
                                slot.frames_in_window as f64 / elapsed_win.as_secs_f64();
                            tracing::info!(
                                slot = idx,
                                fps = format_args!("{:.1}", slot.fps_estimate),
                                total_frames = slot.frames_rendered,
                                hwdec = %slot.hwdec_current,
                                res = %slot.video_res,
                                "POC periodic stats"
                            );
                            slot.frames_in_window = 0;
                            slot.window_started_at = Instant::now();
                        }

                        ui.vertical(|ui| {
                            ui.image((slot.tile.texture_id(), egui::vec2(tile_w, tile_h - 20.0)));
                            let age = slot
                                .last_frame_at
                                .map(|t| format!("{:.1}s", t.elapsed().as_secs_f32()))
                                .unwrap_or_else(|| "-".to_string());
                            ui.small(format!(
                                "{} | {} | {} | hwdec: {} | {:.1}fps | f:{} | {}",
                                slot.label,
                                slot.video_res,
                                slot.video_codec,
                                slot.hwdec_current,
                                slot.fps_estimate,
                                slot.frames_rendered,
                                age
                            ));
                        });

                        if (idx + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
        });

        for log_line in pending_logs {
            self.push_log(log_line);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Explicit clean teardown on GL thread before window destruction.
        self.stop_streams();
    }
}

fn main() -> eframe::Result<()> {
    let log_path = init_poc_logging();
    tracing::info!(log_file = %log_path.display(), "HikView media_poc starting");

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 860.0]),
        ..Default::default()
    };

    eframe::run_native(
        "HikView G0 Media POC",
        options,
        Box::new(move |_cc| Ok(Box::new(MediaPocApp::new(log_path)))),
    )
}
