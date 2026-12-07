//! G0 Technical POC: `eframe`/`egui` (`glow`) + `libmpv` OpenGL Render API.
//!
//! Features:
//! - Runtime RTSP credential & URL input (no hardcoded passwords; redacted logs)
//! - Configurable stream count (`1 / 4 / 9 / 16 / 25`) and `Sub` / `Main` profile
//! - Per-tile `hwdec-current` & frame update diagnostics
//! - Clean GL render-context + mpv teardown on stop/exit

use std::ffi::{c_char, c_void};
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;
use hikview::core::{percent_encode_userinfo, redact_url_userinfo};
use hikview::media::mpv::{MpvCore, MpvLibrary, MpvRenderContext};
use hikview::media::renderer::GlVideoTile;
use tracing_subscriber::EnvFilter;

struct StreamSlot {
    // Field order matters: `render_ctx` MUST drop before `core`, and both before `tile`
    // if `tile` is dropped on the GL thread.
    render_ctx: MpvRenderContext,
    core: MpvCore,
    tile: GlVideoTile,
    label: String,
    hwdec_current: String,
    frames_rendered: u64,
    last_frame_at: Option<Instant>,
}

struct MediaPocApp {
    mpv_lib: Option<Arc<MpvLibrary>>,
    lib_error: Option<String>,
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
}

impl MediaPocApp {
    fn new() -> Self {
        let (mpv_lib, lib_error) = match MpvLibrary::load() {
            Ok(lib) => (Some(lib), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Self {
            mpv_lib,
            lib_error,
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
        }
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
        self.slots.clear();
        let Some(lib) = self.mpv_lib.as_ref().map(Arc::clone) else {
            self.status_line = self
                .lib_error
                .clone()
                .unwrap_or_else(|| "libmpv unavailable".to_string());
            return;
        };

        let Some(gl_ctx) = frame.gl().cloned() else {
            self.status_line = "OpenGL (glow) context unavailable".to_string();
            return;
        };

        let gl_ptr: *const eframe::glow::Context = Arc::as_ptr(&gl_ctx);

        for idx in 0..self.stream_count {
            let ch = self.channel_start + idx as u32;
            let url = self.build_rtsp_url(ch);
            let safe_url = redact_url_userinfo(&url);

            let core = match MpvCore::new(Arc::clone(&lib), self.rtsp_tcp) {
                Ok(c) => c,
                Err(e) => {
                    self.status_line = format!("Failed creating mpv core #{idx}: {e}");
                    break;
                }
            };

            // SAFETY: Called on the active GL thread; `gl_ptr` is valid for `new_opengl` call.
            let render_ctx = match unsafe {
                MpvRenderContext::new_opengl(
                    &core,
                    glow_get_proc_address,
                    gl_ptr.cast_mut().cast(),
                    ctx.clone(),
                )
            } {
                Ok(rc) => rc,
                Err(e) => {
                    self.status_line = format!("Failed creating GL render context #{idx}: {e}");
                    break;
                }
            };

            let tile = match GlVideoTile::new(frame, 640, 360) {
                Ok(t) => t,
                Err(e) => {
                    self.status_line = format!("Failed creating GL FBO tile #{idx}: {e}");
                    break;
                }
            };

            if let Err(e) = core.load_file(&url) {
                tracing::warn!(url = %safe_url, error = %e, "loadfile failed");
                self.status_line = format!("loadfile failed ({safe_url}): {e}");
                break;
            }

            tracing::info!(slot = idx, url = %safe_url, "started POC stream");
            self.slots.push(StreamSlot {
                render_ctx,
                core,
                tile,
                label: format!(
                    "Ch {ch} ({})",
                    if self.use_sub_stream { "Sub" } else { "Main" }
                ),
                hwdec_current: "pending".to_string(),
                frames_rendered: 0,
                last_frame_at: None,
            });
        }

        if !self.slots.is_empty() {
            self.status_line = format!("Running {} stream(s)", self.slots.len());
        }
    }

    fn stop_streams(&mut self) {
        for slot in &self.slots {
            let _ = slot.core.stop();
        }
        self.slots.clear();
        self.status_line = "Stopped all streams cleanly".to_string();
    }
}

impl eframe::App for MediaPocApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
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
            });
            ui.label(&self.status_line);
            if let Some(err) = &self.lib_error {
                ui.colored_label(egui::Color32::RED, err);
            }
        });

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
                        let _ = slot.tile.ensure_size(frame, tile_w as i32, tile_h as i32);
                        if slot.render_ctx.take_needs_render() {
                            if let Err(e) = slot.tile.render(&slot.render_ctx) {
                                tracing::warn!(slot = idx, error = %e, "render_to_fbo failed");
                            } else {
                                slot.frames_rendered += 1;
                                slot.last_frame_at = Some(Instant::now());
                                if let Some(hw) = slot.core.get_property_string("hwdec-current") {
                                    slot.hwdec_current = hw;
                                }
                            }
                        }

                        ui.vertical(|ui| {
                            ui.image((slot.tile.texture_id(), egui::vec2(tile_w, tile_h - 18.0)));
                            let age = slot
                                .last_frame_at
                                .map(|t| format!("{:.1}s", t.elapsed().as_secs_f32()))
                                .unwrap_or_else(|| "-".to_string());
                            ui.small(format!(
                                "{} | hwdec: {} | frames: {} | last: {}",
                                slot.label, slot.hwdec_current, slot.frames_rendered, age
                            ));
                        });

                        if (idx + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Explicit clean teardown on GL thread before window destruction.
        self.stop_streams();
    }
}

unsafe extern "C" fn glow_get_proc_address(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    #[cfg(unix)]
    {
        // SAFETY: `name` is a NUL-terminated OpenGL symbol name from libmpv; `RTLD_DEFAULT`
        // resolves OpenGL symbols loaded in the process on macOS/Linux.
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, name) }
    }
    #[cfg(not(unix))]
    {
        std::ptr::null_mut()
    }
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };

    eframe::run_native(
        "HikView G0 Media POC",
        options,
        Box::new(|_cc| Ok(Box::new(MediaPocApp::new()))),
    )
}
