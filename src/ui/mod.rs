//! G1 + G2 UI: Offline Device Tree, Saved Views, Draft View Editor, and Live Grid.

use std::collections::HashMap;
use std::time::Instant;

use chrono::{Datelike, Local, NaiveDate};
use eframe::egui;
use secrecy::SecretString;
use uuid::Uuid;

use crate::app::AppController;
use crate::core::{
    AppSettings, Availability, Camera, Device, DeviceReachability, DeviceUpsert, GridLayout,
    HttpScheme, RtspTransport, StreamQuality,
};
use crate::live::manager::{LiveManager, SlotStatus};
use crate::live::reconnect::StreamLifecycleState;
use crate::playback::manager::PlaybackManager;
use crate::playback::search::{CalendarCache, CalendarCacheKey};
use crate::playback::timeline::LocalDayWindow;
use crate::providers::manual::ManualChannelSpec;
use crate::views::{ViewDraft, ViewError};

#[derive(Clone)]
enum DragPayload {
    Camera(Uuid),
    Slot(u8),
}

struct NvrFormState {
    editing_id: Option<Uuid>,
    name: String,
    host: String,
    scheme: HttpScheme,
    http_port: String,
    rtsp_port: String,
    username: String,
    password: String,
    enabled: bool,
    local_error: Option<String>,
}

impl NvrFormState {
    fn new_blank() -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            host: String::new(),
            scheme: HttpScheme::Http,
            http_port: "80".to_string(),
            rtsp_port: "554".to_string(),
            username: "admin".to_string(),
            password: String::new(),
            enabled: true,
            local_error: None,
        }
    }

    fn from_device(dev: &Device) -> Self {
        Self {
            editing_id: Some(dev.id),
            name: dev.name.clone(),
            host: dev.host.clone(),
            scheme: dev.http_scheme,
            http_port: dev.http_port.to_string(),
            rtsp_port: dev.rtsp_port.to_string(),
            username: dev.username.clone(),
            password: String::new(),
            enabled: dev.enabled,
            local_error: None,
        }
    }
}

struct ManualCamFormState {
    device_id: Uuid,
    device_name: String,
    channel_id: String,
    name: String,
    main_stream_id: String,
    sub_stream_id: String,
    local_error: Option<String>,
}

pub struct HikViewApp {
    controller: AppController,
    live: LiveManager,
    playback: PlaybackManager,
    calendar_cache: CalendarCache,
    playback_camera_id: Option<Uuid>,
    playback_date: NaiveDate,
    tree_filter: String,
    nvr_form: Option<NvrFormState>,
    manual_form: Option<ManualCamFormState>,
    alias_form: Option<(Uuid, String, String)>,
    settings_form: Option<(usize, RtspTransport)>,
    view_draft: Option<ViewDraft>,
    selected_slot: Option<u8>,
    fullscreen_slot: Option<u8>,
    pending_unsaved_switch: Option<Uuid>,
    pending_shrink_confirm: Option<(GridLayout, usize)>,
    pending_delete_view: Option<(Uuid, String)>,
}

impl HikViewApp {
    pub fn new(controller: AppController) -> Self {
        Self {
            controller,
            live: LiveManager::new(),
            playback: PlaybackManager::new(),
            calendar_cache: CalendarCache::default(),
            playback_camera_id: None,
            playback_date: Local::now().date_naive(),
            tree_filter: String::new(),
            nvr_form: None,
            manual_form: None,
            alias_form: None,
            settings_form: None,
            view_draft: None,
            selected_slot: None,
            fullscreen_slot: None,
            pending_unsaved_switch: None,
            pending_shrink_confirm: None,
            pending_delete_view: None,
        }
    }

    fn enter_playback(
        &mut self,
        camera_id: Uuid,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
        ctx: &egui::Context,
        force_refresh: bool,
    ) {
        self.live.stop_all();
        self.view_draft = None;
        self.fullscreen_slot = None;
        self.playback_camera_id = Some(camera_id);

        let Some(cam) = cameras.get(&camera_id) else {
            return;
        };
        let Some(dev) = devices.get(&cam.device_id) else {
            return;
        };
        let Some(window) = LocalDayWindow::from_date_and_tz(self.playback_date, &Local) else {
            return;
        };

        let search_gen = self.playback.begin_search(camera_id);
        let tz_offset = Local::now().offset().local_minus_utc();
        let key = CalendarCacheKey {
            device_id: dev.id,
            camera_id: cam.id,
            date: self.playback_date,
            tz_offset_secs: tz_offset,
        };

        if !force_refresh && let Some(cached) = self.calendar_cache.get(&key, Instant::now()) {
            self.playback
                .apply_search_results(search_gen, cached.to_vec(), &window);
            return;
        }

        self.controller.search_playback_day(
            dev.clone(),
            cam.clone(),
            self.playback_date,
            search_gen,
            ctx,
        );
    }

    fn exit_playback(&mut self) {
        self.playback.stop();
        self.playback_camera_id = None;
        self.controller.live_dirty = true;
    }

    fn switch_to_view(&mut self, view_id: Uuid) {
        if let Some(draft) = &self.view_draft
            && draft.dirty
        {
            self.pending_unsaved_switch = Some(view_id);
            return;
        }
        self.view_draft = None;
        self.fullscreen_slot = None;
        self.controller.active_view_id = Some(view_id);
        self.controller.live_dirty = true;
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::left("device_tree_panel")
            .resizable(true)
            .default_size(310.0)
            .show(ui, |ui| {
                // Saved Views section
                ui.horizontal(|ui| {
                    ui.heading("Saved Views");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Settings").clicked() {
                            self.settings_form = Some((
                                self.controller.settings.max_active_streams,
                                self.controller.settings.rtsp_transport,
                            ));
                        }
                        if ui.button("+ New View").clicked() {
                            let order = self.controller.views.len() as i64;
                            self.view_draft = Some(ViewDraft::new_empty(
                                format!("View {}", order + 1),
                                GridLayout::Four,
                                order,
                            ));
                            self.selected_slot = Some(0);
                        }
                    });
                });

                let views = self.controller.views.clone();
                let startup_id = self.controller.settings.startup_view_id;
                let active_id = self.controller.active_view_id;

                if views.is_empty() {
                    ui.small("No Saved Views. Create one to arrange cameras.");
                } else {
                    for view in &views {
                        let is_active = active_id == Some(view.id);
                        let is_startup = startup_id == Some(view.id);
                        ui.horizontal(|ui| {
                            let star = if is_startup { "*" } else { "" };
                            let label = format!("{}{} ({})", star, view.name, view.layout.count());
                            if ui.selectable_label(is_active, label).clicked() {
                                self.switch_to_view(view.id);
                            }
                            if ui.small_button("Edit").clicked() {
                                self.view_draft = Some(ViewDraft::from_saved(view));
                                self.selected_slot = Some(0);
                            }
                            if ui.small_button("Dup").clicked() {
                                self.controller.duplicate_view(
                                    view.id,
                                    format!("{} Copy", view.name),
                                    ctx,
                                );
                            }
                            if ui
                                .small_button(if is_startup { "Unpin" } else { "Start" })
                                .clicked()
                            {
                                let next = if is_startup { None } else { Some(view.id) };
                                self.controller.set_startup_view(next, ctx);
                            }
                            if ui.small_button("Del").clicked() {
                                self.pending_delete_view = Some((view.id, view.name.clone()));
                            }
                        });
                    }
                }

                ui.separator();

                // Device Tree section
                ui.horizontal(|ui| {
                    ui.heading("Devices (NVRs)");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("+ Add NVR").clicked() {
                            self.nvr_form = Some(NvrFormState::new_blank());
                        }
                    });
                });

                ui.horizontal(|ui| {
                    ui.label("Filter:");
                    ui.text_edit_singleline(&mut self.tree_filter);
                });
                ui.separator();

                let filter = self.tree_filter.trim().to_ascii_lowercase();
                let tree_snapshot = self.controller.tree.clone();
                let in_editor = self.view_draft.is_some();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    if tree_snapshot.is_empty() {
                        ui.label("No NVRs configured yet. Click '+ Add NVR' to begin.");
                    }

                    for group in &tree_snapshot {
                        let dev = &group.device;
                        let dev_matches = filter.is_empty()
                            || dev.name.to_ascii_lowercase().contains(&filter)
                            || dev.host.to_ascii_lowercase().contains(&filter);

                        let matching_cams: Vec<_> = group
                            .cameras
                            .iter()
                            .filter(|c| {
                                filter.is_empty()
                                    || dev_matches
                                    || c.display_name().to_ascii_lowercase().contains(&filter)
                                    || c.channel_id.to_ascii_lowercase().contains(&filter)
                            })
                            .collect();

                        if !dev_matches && matching_cams.is_empty() {
                            continue;
                        }

                        let badge = match group.reachability {
                            DeviceReachability::Unknown => "[Unknown]",
                            DeviceReachability::Reachable => "[Reachable]",
                            DeviceReachability::AuthError => "[AuthError]",
                            DeviceReachability::Offline => "[Offline]",
                        };

                        let header = format!("{} {} ({})", badge, dev.name, group.cameras.len());
                        egui::CollapsingHeader::new(header)
                            .id_salt(dev.id)
                            .default_open(true)
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.small_button("Test").clicked() {
                                        self.controller.test_device(dev.id, ctx);
                                    }
                                    if ui.small_button("Discover").clicked() {
                                        self.controller.discover_device(dev.id, ctx);
                                    }
                                    if ui.small_button("+ Manual").clicked() {
                                        self.manual_form = Some(ManualCamFormState {
                                            device_id: dev.id,
                                            device_name: dev.name.clone(),
                                            channel_id: String::new(),
                                            name: String::new(),
                                            main_stream_id: String::new(),
                                            sub_stream_id: String::new(),
                                            local_error: None,
                                        });
                                    }
                                    if ui.small_button("Edit").clicked() {
                                        self.nvr_form = Some(NvrFormState::from_device(dev));
                                    }
                                    if ui.small_button("Delete").clicked() {
                                        self.controller.request_delete_preview(
                                            dev.id,
                                            dev.name.clone(),
                                            ctx,
                                        );
                                    }
                                });

                                for cam in matching_cams {
                                    let avail = match cam.availability {
                                        Availability::Available => "OK",
                                        Availability::Unavailable => "Missing",
                                        Availability::Unknown => "?",
                                    };
                                    let label = format!(
                                        "ch {} | {} [{}]",
                                        cam.channel_id,
                                        cam.display_name(),
                                        avail
                                    );
                                    ui.horizontal(|ui| {
                                        let resp = ui.dnd_drag_source(
                                            ui.make_persistent_id(("cam_drag", cam.id)),
                                            DragPayload::Camera(cam.id),
                                            |ui| ui.selectable_label(false, label),
                                        );
                                        if in_editor
                                            && resp.response.clicked()
                                            && let (Some(draft), Some(pos)) =
                                                (&mut self.view_draft, self.selected_slot)
                                        {
                                            let _ = draft.assign_camera(
                                                pos,
                                                cam.id,
                                                StreamQuality::Auto,
                                            );
                                        }
                                        if !in_editor && ui.small_button("Play").clicked() {
                                            let (devs, cams) =
                                                self.controller.devices_and_cameras_maps();
                                            self.enter_playback(cam.id, &devs, &cams, ctx, false);
                                        }
                                        if ui.small_button("Alias").clicked() {
                                            self.alias_form = Some((
                                                cam.id,
                                                cam.name.clone(),
                                                cam.alias.clone().unwrap_or_default(),
                                            ));
                                        }
                                    });
                                }
                            });
                    }
                });
            });
    }

    fn render_view_editor(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        let Some(mut draft) = self.view_draft.take() else {
            return;
        };
        let mut keep_open = true;

        ui.horizontal(|ui| {
            ui.heading(if draft.is_new {
                "New View (Draft)"
            } else {
                "Edit View (Draft)"
            });
            ui.separator();
            ui.label("Name:");
            let mut name_buf = draft.name.clone();
            if ui.text_edit_singleline(&mut name_buf).changed() {
                draft.set_name(name_buf);
            }

            ui.label("Layout:");
            for layout in [
                GridLayout::One,
                GridLayout::Four,
                GridLayout::Nine,
                GridLayout::Sixteen,
            ] {
                if ui
                    .selectable_label(draft.layout == layout, format!("{}", layout.count()))
                    .clicked()
                    && draft.layout != layout
                {
                    match draft.resize_layout(layout, false) {
                        Ok(()) => {
                            if self.selected_slot.is_some_and(|s| s >= layout.count()) {
                                self.selected_slot = Some(0);
                            }
                        }
                        Err(ViewError::ShrinkConfirmationRequired { dropped_count, .. }) => {
                            self.pending_shrink_confirm = Some((layout, dropped_count));
                        }
                        Err(_) => {}
                    }
                }
            }

            if ui.button("Save View").clicked() {
                self.controller.save_view_draft(draft.clone(), ctx);
                keep_open = false;
            }
            if ui.button("Cancel").clicked() {
                keep_open = false;
            }
        });

        ui.small("Click a slot to select it, then click or drag-and-drop a camera from the left Device Tree. Drag slots onto each other to swap.");
        ui.separator();

        let cols = draft.layout.cols();
        let total = draft.layout.count() as usize;
        let avail = ui.available_size();
        let cell_w = ((avail.x - 16.0) / cols as f32).max(120.0);
        let cell_h = ((avail.y - 16.0) / cols as f32).max(90.0);

        egui::Grid::new("view_editor_grid")
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                for idx in 0..total {
                    let pos = idx as u8;
                    let is_selected = self.selected_slot == Some(pos);
                    let slot = draft.slot_at(pos).cloned();

                    let frame = egui::Frame::group(ui.style()).stroke(if is_selected {
                        egui::Stroke::new(2.0, egui::Color32::LIGHT_BLUE)
                    } else {
                        egui::Stroke::new(1.0, egui::Color32::DARK_GRAY)
                    });

                    let (_, payload) = ui.dnd_drop_zone::<DragPayload, _>(frame, |ui| {
                        ui.set_min_size(egui::vec2(cell_w, cell_h));
                        ui.set_max_size(egui::vec2(cell_w, cell_h));
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(is_selected, format!("Slot {}", pos + 1))
                                .clicked()
                            {
                                self.selected_slot = Some(pos);
                            }
                            if slot.as_ref().and_then(|s| s.camera_id).is_some()
                                && ui.small_button("Clear").clicked()
                            {
                                let _ = draft.clear_slot(pos);
                            }
                        });

                        let cam_label = match slot.as_ref().and_then(|s| s.camera_id) {
                            Some(cid) => cameras
                                .get(&cid)
                                .map(|c| format!("ch {} - {}", c.channel_id, c.display_name()))
                                .unwrap_or_else(|| format!("Missing camera {cid}")),
                            None => "(Empty slot)".to_string(),
                        };

                        ui.dnd_drag_source(
                            ui.make_persistent_id(("slot_drag", pos)),
                            DragPayload::Slot(pos),
                            |ui| ui.label(cam_label),
                        );

                        let current_q = slot.map(|s| s.quality).unwrap_or(StreamQuality::Auto);
                        ui.horizontal(|ui| {
                            for q in [StreamQuality::Auto, StreamQuality::Main, StreamQuality::Sub]
                            {
                                let label = match q {
                                    StreamQuality::Auto => "Auto",
                                    StreamQuality::Main => "Main",
                                    StreamQuality::Sub => "Sub",
                                };
                                if ui.selectable_label(current_q == q, label).clicked() {
                                    let _ = draft.set_slot_quality(pos, q);
                                }
                            }
                        });
                    });

                    if let Some(dropped) = payload {
                        match *dropped {
                            DragPayload::Camera(cam_id) => {
                                let _ = draft.assign_camera(pos, cam_id, StreamQuality::Auto);
                            }
                            DragPayload::Slot(src_pos) => {
                                let _ = draft.swap_slots(src_pos, pos);
                            }
                        }
                        self.selected_slot = Some(pos);
                    }

                    if (idx + 1) % cols == 0 {
                        ui.end_row();
                    }
                }
            });

        if keep_open {
            self.view_draft = Some(draft);
        }
    }

    fn render_live_grid(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        if self.controller.live_dirty {
            self.controller.live_dirty = false;
            let active_view = self.controller.active_view().cloned();
            let passwords = active_view
                .as_ref()
                .map(|v| self.controller.decrypt_passwords_for_view(v, cameras))
                .unwrap_or_default();

            self.live.apply_view(
                ctx,
                frame,
                active_view.as_ref(),
                self.fullscreen_slot,
                devices,
                cameras,
                &passwords,
                self.controller.settings.rtsp_transport,
                self.controller.settings.max_active_streams,
            );
        }

        let Some(view) = self.controller.active_view().cloned() else {
            ui.heading("HikView — Select or Create a Saved View");
            ui.separator();
            ui.label(format!(
                "Loaded {} NVR(s) and {} Saved View(s) offline.",
                self.controller.tree.len(),
                self.controller.views.len()
            ));
            ui.small("Select a View on the left, or click '+ New View' to build a 1/4/9/16 grid.");
            return;
        };

        let avail = ui.available_size();
        let cols = if self.fullscreen_slot.is_some() {
            1
        } else {
            view.layout.cols()
        };
        let tile_w = ((avail.x - 16.0) / cols as f32).max(120.0);
        let tile_h = ((avail.y - 44.0) / cols as f32).max(90.0);
        let due_reconnect = self
            .live
            .tick_and_render(frame, tile_w as i32, tile_h as i32);
        if !due_reconnect.is_empty() {
            self.controller.live_dirty = true;
        }

        ui.horizontal(|ui| {
            ui.heading(&view.name);
            ui.label(format!(
                "({} streams active / {} max)",
                self.live.active_stream_count(),
                self.controller.settings.max_active_streams
            ));
            if ui.button("Edit View").clicked() {
                self.view_draft = Some(ViewDraft::from_saved(&view));
                self.selected_slot = Some(0);
            }
            if let Some(fs) = self.fullscreen_slot
                && ui
                    .button(format!("Exit Fullscreen (Slot {})", fs + 1))
                    .clicked()
            {
                self.fullscreen_slot = None;
                self.controller.live_dirty = true;
            }
            if ui.button("Stop All").clicked() {
                self.live.stop_all();
            }
            if ui.button("Reload View").clicked() {
                self.controller.live_dirty = true;
            }
        });
        ui.separator();

        if let Some(fs_pos) = self.fullscreen_slot {
            self.render_live_tile(ui, fs_pos, tile_w, tile_h, true);
            return;
        }

        let total = view.layout.count() as usize;
        egui::Grid::new("live_video_grid")
            .spacing([4.0, 4.0])
            .show(ui, |ui| {
                for idx in 0..total {
                    let pos = idx as u8;
                    self.render_live_tile(ui, pos, tile_w, tile_h, false);
                    if (idx + 1) % cols == 0 {
                        ui.end_row();
                    }
                }
            });
    }

    fn render_live_tile(
        &mut self,
        ui: &mut egui::Ui,
        pos: u8,
        w: f32,
        h: f32,
        is_fullscreen: bool,
    ) {
        let status = self.live.slot_status(pos);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_size(egui::vec2(w, h));
            ui.set_max_size(egui::vec2(w, h));

            ui.horizontal(|ui| {
                ui.small(format!("Slot {}", pos + 1));
                match &status {
                    SlotStatus::Active(key) => {
                        if let Some(state) = self.live.session_state(key) {
                            let badge = match state {
                                StreamLifecycleState::Playing { hwdec, .. } => {
                                    format!("Playing ({hwdec})")
                                }
                                StreamLifecycleState::Stale { last_frame_ms } => {
                                    format!("STALE (last frame @{last_frame_ms}ms)")
                                }
                                other => other.label().to_string(),
                            };
                            ui.small(badge);
                        }
                        if !is_fullscreen && ui.small_button("Full").clicked() {
                            self.fullscreen_slot = Some(pos);
                            self.controller.live_dirty = true;
                        }
                    }
                    SlotStatus::Empty => {
                        ui.small("Empty");
                    }
                    SlotStatus::CameraUnavailable(reason) => {
                        ui.colored_label(egui::Color32::YELLOW, reason);
                    }
                    SlotStatus::BudgetExceeded => {
                        ui.colored_label(egui::Color32::LIGHT_RED, "Stream budget exceeded");
                    }
                    SlotStatus::MediaLibraryMissing(err) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, err);
                    }
                }
            });

            if let SlotStatus::Active(key) = status
                && let Some(tex_id) = self.live.session_texture_id(&key)
            {
                let img_size = egui::vec2((w - 8.0).max(64.0), (h - 28.0).max(48.0));
                ui.image(egui::load::SizedTexture::new(tex_id, img_size));
            }
        });
    }

    fn render_dialogs(&mut self, ctx: &egui::Context) {
        self.render_nvr_dialog(ctx);
        self.render_manual_cam_dialog(ctx);
        self.render_alias_dialog(ctx);
        self.render_settings_dialog(ctx);
        self.render_delete_dialog(ctx);

        if let Some((target_layout, dropped_count)) = self.pending_shrink_confirm {
            egui::Window::new("Confirm Layout Shrink")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Shrinking layout to {} will remove {} assigned camera(s) outside the new bounds.",
                        target_layout.count(),
                        dropped_count
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Confirm Shrink").clicked() {
                            if let Some(draft) = &mut self.view_draft {
                                let _ = draft.resize_layout(target_layout, true);
                                if self.selected_slot.is_some_and(|s| s >= target_layout.count()) {
                                    self.selected_slot = Some(0);
                                }
                            }
                            self.pending_shrink_confirm = None;
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_shrink_confirm = None;
                        }
                    });
                });
        }

        if let Some(target_view_id) = self.pending_unsaved_switch {
            egui::Window::new("Unsaved View Changes")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("You have unsaved edits in the current View draft.");
                    ui.horizontal(|ui| {
                        if ui.button("Save & Switch").clicked() {
                            if let Some(draft) = self.view_draft.take() {
                                self.controller.save_view_draft(draft, ctx);
                            }
                            self.controller.active_view_id = Some(target_view_id);
                            self.controller.live_dirty = true;
                            self.pending_unsaved_switch = None;
                        }
                        if ui.button("Discard & Switch").clicked() {
                            self.view_draft = None;
                            self.controller.active_view_id = Some(target_view_id);
                            self.controller.live_dirty = true;
                            self.pending_unsaved_switch = None;
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_unsaved_switch = None;
                        }
                    });
                });
        }

        if let Some((view_id, view_name)) = self.pending_delete_view.clone() {
            egui::Window::new("Confirm Delete View")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("Delete Saved View '{view_name}'?"));
                    ui.horizontal(|ui| {
                        if ui.button("Confirm Delete").clicked() {
                            self.controller.delete_view(view_id, ctx);
                            if self.view_draft.as_ref().is_some_and(|d| d.id == view_id) {
                                self.view_draft = None;
                            }
                            self.pending_delete_view = None;
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_delete_view = None;
                        }
                    });
                });
        }
    }

    fn render_nvr_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.nvr_form.take() else {
            return;
        };
        let mut keep_open = true;
        let title = if form.editing_id.is_some() {
            "Edit NVR"
        } else {
            "Add NVR"
        };

        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("nvr_form_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut form.name);
                        ui.end_row();

                        ui.label("Host / IP:");
                        ui.text_edit_singleline(&mut form.host);
                        ui.end_row();

                        ui.label("Scheme:");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut form.scheme, HttpScheme::Http, "HTTP");
                            ui.radio_value(&mut form.scheme, HttpScheme::Https, "HTTPS");
                        });
                        ui.end_row();

                        ui.label("HTTP Port:");
                        ui.text_edit_singleline(&mut form.http_port);
                        ui.end_row();

                        ui.label("RTSP Port:");
                        ui.text_edit_singleline(&mut form.rtsp_port);
                        ui.end_row();

                        ui.label("Username:");
                        ui.text_edit_singleline(&mut form.username);
                        ui.end_row();

                        ui.label("Password:");
                        ui.add(egui::TextEdit::singleline(&mut form.password).password(true));
                        ui.end_row();
                    });

                if form.editing_id.is_some() {
                    ui.small("Leave password blank to keep existing encrypted credential.");
                }

                if let Some(err) = &form.local_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, err);
                }

                ui.horizontal(|ui| {
                    if ui.button("Test Connection").clicked() {
                        match form.http_port.trim().parse::<u16>() {
                            Ok(port) if port > 0 => {
                                self.controller.test_unsaved(
                                    form.scheme,
                                    form.host.clone(),
                                    port,
                                    form.username.clone(),
                                    SecretString::from(form.password.clone()),
                                    ctx,
                                );
                            }
                            _ => form.local_error = Some("Invalid HTTP port".to_string()),
                        }
                    }

                    if ui.button("Save").clicked() {
                        let http_port = form.http_port.trim().parse::<u16>().unwrap_or(0);
                        let rtsp_port = form.rtsp_port.trim().parse::<u16>().unwrap_or(0);
                        let password = if form.password.is_empty() {
                            None
                        } else {
                            Some(SecretString::from(form.password.clone()))
                        };

                        let upsert = DeviceUpsert {
                            id: form.editing_id.unwrap_or_else(Uuid::new_v4),
                            name: form.name.clone(),
                            host: form.host.clone(),
                            http_scheme: form.scheme,
                            http_port,
                            rtsp_port,
                            username: form.username.clone(),
                            password,
                            enabled: form.enabled,
                        };
                        match upsert.validate() {
                            Ok(()) => {
                                self.controller.save_device(upsert, ctx);
                                keep_open = false;
                            }
                            Err(e) => form.local_error = Some(e.to_string()),
                        }
                    }

                    if ui.button("Cancel").clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.nvr_form = Some(form);
        }
    }

    fn render_manual_cam_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.manual_form.take() else {
            return;
        };
        let mut keep_open = true;

        egui::Window::new(format!("Add Manual Camera ({})", form.device_name))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("manual_cam_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Channel ID:");
                        ui.text_edit_singleline(&mut form.channel_id);
                        ui.end_row();

                        ui.label("Name:");
                        ui.text_edit_singleline(&mut form.name);
                        ui.end_row();

                        ui.label("Main Stream ID:");
                        ui.text_edit_singleline(&mut form.main_stream_id);
                        ui.end_row();

                        ui.label("Sub Stream ID:");
                        ui.text_edit_singleline(&mut form.sub_stream_id);
                        ui.end_row();
                    });

                if let Some(err) = &form.local_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, err);
                }

                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        let main = (!form.main_stream_id.trim().is_empty())
                            .then_some(form.main_stream_id.as_str());
                        let sub = (!form.sub_stream_id.trim().is_empty())
                            .then_some(form.sub_stream_id.as_str());
                        match ManualChannelSpec::validate(&form.channel_id, &form.name, main, sub) {
                            Ok(spec) => {
                                self.controller.add_manual_camera(form.device_id, spec, ctx);
                                keep_open = false;
                            }
                            Err(e) => form.local_error = Some(e.to_string()),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.manual_form = Some(form);
        }
    }

    fn render_alias_dialog(&mut self, ctx: &egui::Context) {
        let Some((cam_id, orig_name, mut alias_buf)) = self.alias_form.take() else {
            return;
        };
        let mut keep_open = true;

        egui::Window::new(format!("Set Camera Alias ({orig_name})"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Alias (leave empty to use discovery name):");
                ui.text_edit_singleline(&mut alias_buf);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        let next = (!alias_buf.trim().is_empty()).then_some(alias_buf.clone());
                        self.controller.set_camera_alias(cam_id, next, ctx);
                        keep_open = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.alias_form = Some((cam_id, orig_name, alias_buf));
        }
    }

    fn render_settings_dialog(&mut self, ctx: &egui::Context) {
        let Some((mut max_streams, mut transport)) = self.settings_form.take() else {
            return;
        };
        let mut keep_open = true;

        egui::Window::new("HikView Settings & Maintenance")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Max active streams:");
                        ui.add(egui::DragValue::new(&mut max_streams).range(1..=64));
                        ui.end_row();

                        ui.label("RTSP transport:");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut transport, RtspTransport::Tcp, "TCP (Default)");
                            ui.radio_value(&mut transport, RtspTransport::Udp, "UDP");
                        });
                        ui.end_row();
                    });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Backup SQLite DB").clicked() {
                        self.controller.backup_database_now();
                    }
                    if ui.button("Export Config JSON (No Secrets)").clicked() {
                        self.controller.export_config_json_now();
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Save Settings").clicked() {
                        let new_settings = AppSettings {
                            startup_view_id: self.controller.settings.startup_view_id,
                            max_active_streams: max_streams,
                            rtsp_transport: transport,
                        };
                        self.controller.save_app_settings(new_settings, ctx);
                        keep_open = false;
                    }
                    if ui.button("Close").clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.settings_form = Some((max_streams, transport));
        }
    }

    fn render_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.controller.pending_delete.clone() else {
            return;
        };

        egui::Window::new("Confirm Delete NVR")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Delete NVR '{}' and its stored credentials/cameras?",
                    pending.device_name
                ));
                if pending.affected_views.is_empty() {
                    ui.label("No Saved Views reference this NVR.");
                } else {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        "The following Saved Views have slots that will be cleared:",
                    );
                    for (_, view_name) in &pending.affected_views {
                        ui.label(format!("  - {view_name}"));
                    }
                }

                ui.horizontal(|ui| {
                    if ui.button("Confirm Delete").clicked() {
                        self.controller
                            .confirm_delete_device(pending.device_id, ctx);
                    }
                    if ui.button("Cancel").clicked() {
                        self.controller.pending_delete = None;
                    }
                });
            });
    }
}

impl eframe::App for HikViewApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.controller.poll_events();

        if let Some(key_err) = self.controller.key_error.clone() {
            egui::Panel::top("key_recovery_banner").show(ui, |ui| {
                ui.colored_label(egui::Color32::LIGHT_RED, key_err);
                if ui
                    .button("Reset Stored Passwords & Generate New master.key (Preserves Views)")
                    .clicked()
                {
                    self.controller.explicit_reset_credentials(&ctx);
                }
            });
        }

        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.controller.status_line);
                if let Some(err) = &self.controller.last_error {
                    ui.separator();
                    ui.colored_label(egui::Color32::LIGHT_RED, err);
                }
            });
        });

        self.render_sidebar(ui, &ctx);
        self.render_dialogs(&ctx);

        let (devices, cameras) = self.controller.devices_and_cameras_maps();

        if let Some(outcome) = self.controller.latest_playback_search.take() {
            match outcome.result {
                Ok(segments) => {
                    if let Some(cam) = cameras.get(&outcome.camera_id) {
                        let key = CalendarCacheKey {
                            device_id: cam.device_id,
                            camera_id: outcome.camera_id,
                            date: outcome.window.date,
                            tz_offset_secs: Local::now().offset().local_minus_utc(),
                        };
                        self.calendar_cache
                            .insert_success(key, segments.clone(), Instant::now());
                    }
                    self.playback.apply_search_results(
                        outcome.generation,
                        segments,
                        &outcome.window,
                    );
                }
                Err(err) => {
                    self.playback.apply_search_error(outcome.generation, err);
                }
            }
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(cam_id) = self.playback_camera_id {
                self.render_playback_panel(ui, &ctx, frame, cam_id, &devices, &cameras);
            } else if self.view_draft.is_some() {
                self.render_view_editor(ui, &ctx, &cameras);
            } else {
                self.render_live_grid(ui, &ctx, frame, &devices, &cameras);
            }
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.live.stop_all();
        self.playback.stop();
    }
}

impl HikViewApp {
    #[allow(clippy::too_many_arguments)]
    fn render_playback_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        cam_id: Uuid,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        let cam = cameras.get(&cam_id);
        let dev = cam.and_then(|c| devices.get(&c.device_id));
        let pw = dev.and_then(|d| self.controller.decrypt_password_for_device(d.id));
        let window = LocalDayWindow::from_date_and_tz(self.playback_date, &Local);

        ui.horizontal(|ui| {
            if ui.button("< Back to Live").clicked() {
                self.exit_playback();
                return;
            }
            let title = cam
                .map(|c| format!("Playback: ch {} - {}", c.channel_id, c.display_name()))
                .unwrap_or_else(|| "Playback".to_string());
            ui.heading(title);
            ui.separator();

            if ui.button("< Day").clicked()
                && let Some(prev) = self.playback_date.pred_opt()
            {
                self.playback_date = prev;
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            ui.label(self.playback_date.format("%Y-%m-%d").to_string());
            if ui.button("Day >").clicked()
                && let Some(next) = self.playback_date.succ_opt()
            {
                self.playback_date = next;
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            if ui.button("Today").clicked() {
                self.playback_date = Local::now().date_naive();
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            if ui.button("Refresh").clicked() {
                self.enter_playback(cam_id, devices, cameras, ctx, true);
            }
            ui.separator();
            if ui.button("Play/Pause").clicked() {
                self.playback.toggle_pause();
            }
            if ui.button("Stop").clicked() {
                self.playback.stop();
            }
            ui.label(self.playback.state.label());
        });

        // Month calendar day strip highlighting cached days with recordings
        if let (Some(c), Some(d)) = (cam, dev) {
            let tz_offset = Local::now().offset().local_minus_utc();
            let now_inst = Instant::now();
            ui.horizontal_wrapped(|ui| {
                ui.small("Month:");
                for day in 1..=31 {
                    let Some(date) = NaiveDate::from_ymd_opt(
                        self.playback_date.year(),
                        self.playback_date.month(),
                        day,
                    ) else {
                        continue;
                    };
                    let key = CalendarCacheKey {
                        device_id: d.id,
                        camera_id: c.id,
                        date,
                        tz_offset_secs: tz_offset,
                    };
                    let has_rec = self
                        .calendar_cache
                        .get(&key, now_inst)
                        .is_some_and(|s| !s.is_empty());
                    let is_cur = date == self.playback_date;
                    let label = if has_rec {
                        format!("{day}*")
                    } else {
                        format!("{day}")
                    };
                    if ui.selectable_label(is_cur, label).clicked() {
                        self.playback_date = date;
                        self.enter_playback(cam_id, devices, cameras, ctx, false);
                    }
                }
            });
        }
        ui.separator();

        let avail = ui.available_size();
        let video_h = (avail.y - 72.0).max(180.0);
        self.playback.tick_and_render(
            ctx,
            frame,
            window.as_ref(),
            dev,
            cam,
            pw.as_ref(),
            self.controller.settings.rtsp_transport,
            avail.x as i32,
            video_h as i32,
        );

        if let Some(tex_id) = self.playback.texture_id() {
            ui.image(egui::load::SizedTexture::new(
                tex_id,
                egui::vec2(avail.x.max(64.0), video_h),
            ));
        } else {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_min_size(egui::vec2(avail.x.max(64.0), video_h));
                ui.centered_and_justified(|ui| {
                    ui.label(self.playback.state.label());
                });
            });
        }

        ui.add_space(6.0);
        if let Some(win) = window {
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().max(120.0), 32.0),
                egui::Sense::click_and_drag(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 4.0, egui::Color32::from_gray(35));

            let spans = win.clip_segments(&self.playback.segments);
            for span in spans {
                let x0 = rect.left() + rect.width() * span.start_frac;
                let x1 = rect.left() + rect.width() * span.end_frac;
                let seg_rect = egui::Rect::from_min_max(
                    egui::pos2(x0, rect.top() + 4.0),
                    egui::pos2(x1.max(x0 + 2.0), rect.bottom() - 4.0),
                );
                painter.rect_filled(seg_rect, 2.0, egui::Color32::from_rgb(46, 160, 67));
            }

            if let Some(cur) = self.playback.current_target_utc {
                let elapsed = (cur - win.start_utc).num_seconds() as f32;
                let frac = (elapsed / win.duration_secs as f32).clamp(0.0, 1.0);
                let x = rect.left() + rect.width() * frac;
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    egui::Stroke::new(2.0, egui::Color32::YELLOW),
                );
            }

            if (response.clicked() || response.dragged())
                && let Some(pos) = response.interact_pointer_pos()
            {
                let frac = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let target_utc = win.utc_at_fraction(frac);
                self.playback.queue_seek(target_utc);
            }
        }
    }
}
