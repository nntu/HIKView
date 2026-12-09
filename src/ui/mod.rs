//! G1–G3 UI: Dark Surveillance Theme, Offline Device Tree, Saved Views, Draft Editor, Live Grid & Playback.

pub mod i18n;
pub mod theme;

const APP_VERSION: &str = env!("HIKVIEW_FULL_VERSION");
const BUILD_NUMBER: &str = env!("HIKVIEW_BUILD_NUMBER");
const LOGO_PNG: &[u8] = include_bytes!("../../assets/logo.png");

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate};
use eframe::egui::{self, CornerRadius, Margin, Stroke};
use eframe::glow::{self, HasContext};
use secrecy::SecretString;
use uuid::Uuid;

use crate::app::AppController;
use crate::core::{
    AppSettings, Availability, Camera, Device, DeviceReachability, DeviceUpsert, GridLayout,
    HttpScheme, RtspTransport, StreamQuality,
};
use crate::diagnostics::{ProcessResourceSampler, ProcessResourceStats};
use crate::live::manager::{LiveManager, SlotStatus};
use crate::live::reconnect::StreamLifecycleState;
use crate::playback::manager::{PlaybackManager, PlaybackState};
use crate::playback::search::{CalendarCache, CalendarCacheKey};
use crate::playback::timeline::LocalDayWindow;
use crate::providers::manual::ManualChannelSpec;
use crate::storage::repositories::{
    CryptoMode, TELEMETRY_HIGH_NVR_MBPS, TELEMETRY_HIGH_SUB_BITRATE_KBPS, TELEMETRY_LOW_FPS,
    TELEMETRY_UNSTABLE_UPTIME_PCT, TelemetryEvaluationReport,
};
use crate::ui::theme::{
    ACCENT_BLUE, BG_CANVAS, BG_SURFACE, BORDER_SUBTLE, STATUS_ERR, STATUS_MUTED, STATUS_OK,
    STATUS_WARN, TEXT_MUTED, TEXT_PRIMARY, colored_button, colored_small_button, primary_button,
    status_pill,
};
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

struct RenameFormState {
    camera_id: Uuid,
    orig_name: String,
    name_buf: String,
    sync_nvr: bool,
    sync_osd: bool,
}

impl RenameFormState {
    fn for_camera(cam: &Camera) -> Self {
        Self {
            camera_id: cam.id,
            orig_name: cam.name.clone(),
            name_buf: cam.display_name().to_string(),
            sync_nvr: true,
            sync_osd: true,
        }
    }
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
    alias_form: Option<RenameFormState>,
    settings_form: Option<(Option<Uuid>, usize, RtspTransport)>,
    view_draft: Option<ViewDraft>,
    selected_slot: Option<u8>,
    fullscreen_slot: Option<u8>,
    pending_unsaved_switch: Option<Uuid>,
    live_view_dirty: Option<Uuid>,
    pending_close_confirm: bool,
    allow_close: bool,
    pending_shrink_confirm: Option<(GridLayout, usize)>,
    pending_delete_view: Option<(Uuid, String)>,
    show_about: bool,
    show_device_mgmt: bool,
    show_analytics: bool,
    analytics_hours: i64,
    analytics_data: Option<TelemetryEvaluationReport>,
    last_db_telemetry_at: Instant,
    last_rollup_day: NaiveDate,
    dev_mgmt_filter: String,
    selected_live_slot: Option<u8>,
    sidebar_visible: bool,
    logo_tex: Option<egui::TextureHandle>,
    unlock_password_input: String,
    unlock_error: Option<String>,
    confirm_forgot_master: bool,
    security_cur_pw: String,
    security_new_pw: String,
    security_confirm_pw: String,
    security_feedback: Option<(bool, String)>,
    i18n: i18n::LanguageRegistry,
    debug_enabled: bool,
    show_debug_window: bool,
    gl_info: Option<String>,
    last_debug_log_at: Instant,
    resource_sampler: ProcessResourceSampler,
    latest_resources: Option<ProcessResourceStats>,
    last_resource_ui_at: Instant,
    theme_applied: bool,
}

impl HikViewApp {
    pub fn new(controller: AppController, debug_enabled: bool) -> Self {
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
            live_view_dirty: None,
            pending_close_confirm: false,
            allow_close: false,
            pending_shrink_confirm: None,
            pending_delete_view: None,
            show_about: false,
            show_device_mgmt: false,
            show_analytics: false,
            analytics_hours: 24,
            analytics_data: None,
            last_db_telemetry_at: Instant::now(),
            last_rollup_day: chrono::Utc::now().date_naive(),
            dev_mgmt_filter: String::new(),
            selected_live_slot: Some(0),
            sidebar_visible: true,
            logo_tex: None,
            unlock_password_input: String::new(),
            unlock_error: None,
            confirm_forgot_master: false,
            security_cur_pw: String::new(),
            security_new_pw: String::new(),
            security_confirm_pw: String::new(),
            security_feedback: None,
            i18n: i18n::LanguageRegistry::load_default_and_disk(),
            debug_enabled,
            show_debug_window: false,
            gl_info: None,
            last_debug_log_at: Instant::now(),
            resource_sampler: ProcessResourceSampler::new(),
            latest_resources: None,
            last_resource_ui_at: Instant::now(),
            theme_applied: false,
        }
    }

    fn t(&self) -> i18n::Texts {
        self.i18n.get(&self.controller.settings.ui_language).clone()
    }

    fn apply_language_fonts(&self, ctx: &egui::Context) {
        let preferred = self.t().preferred_fonts();
        theme::configure_unicode_fonts(ctx, &preferred);
    }

    fn switch_to_view(&mut self, view_id: Uuid) {
        if (self.view_draft.as_ref().is_some_and(|d| d.dirty))
            || self.live_view_dirty.is_some_and(|id| id != view_id)
        {
            self.pending_unsaved_switch = Some(view_id);
            return;
        }
        self.view_draft = None;
        self.live_view_dirty = None;
        self.fullscreen_slot = None;
        self.playback_camera_id = None;
        self.playback.stop();
        self.controller.active_view_id = Some(view_id);
        self.controller.live_dirty = true;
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
        let tz_offset = window
            .start_utc
            .with_timezone(&Local)
            .offset()
            .local_minus_utc();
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

    fn render_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::top("app_header")
            .frame(
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let t = self.t();
                    let current_lang = self.controller.settings.ui_language.clone();
                    let lang_choices: Vec<(String, String, String)> = self
                        .i18n
                        .packs()
                        .iter()
                        .map(|p| {
                            (
                                p.code.clone(),
                                p.texts.short_label.clone(),
                                p.texts.language_name.clone(),
                            )
                        })
                        .collect();
                    let toggle_label = if self.sidebar_visible { "◀" } else { "▶" };
                    let toggle_tip = if self.sidebar_visible {
                        &t.hide_sidebar_tip.as_str()
                    } else {
                        &t.show_sidebar_tip.as_str()
                    };
                    if ui.button(toggle_label).on_hover_text(*toggle_tip).clicked() {
                        self.sidebar_visible = !self.sidebar_visible;
                    }
                    if let Some(tex) = &self.logo_tex {
                        ui.image(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(22.0, 22.0),
                        ));
                    }
                    ui.label(
                        egui::RichText::new("HIKVIEW")
                            .size(16.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    status_pill(ui, &format!("v{APP_VERSION}"), STATUS_MUTED);
                    ui.separator();

                    let is_main_tab =
                        !self.show_about && !self.show_device_mgmt && !self.show_analytics;
                    if ui
                        .selectable_label(
                            is_main_tab,
                            egui::RichText::new(&t.tab_main_view).strong(),
                        )
                        .clicked()
                    {
                        self.show_about = false;
                        self.show_device_mgmt = false;
                        self.show_analytics = false;
                    }
                    if ui
                        .selectable_label(
                            self.show_device_mgmt && !self.show_about && !self.show_analytics,
                            egui::RichText::new(&t.tab_device_mgmt).strong(),
                        )
                        .clicked()
                    {
                        self.show_about = false;
                        self.show_analytics = false;
                        self.show_device_mgmt = true;
                        self.nvr_form = None;
                    }
                    if ui
                        .selectable_label(
                            self.show_analytics && !self.show_about,
                            egui::RichText::new(&t.tab_analytics).strong(),
                        )
                        .clicked()
                    {
                        self.show_about = false;
                        self.show_device_mgmt = false;
                        self.show_analytics = true;
                        self.nvr_form = None;
                        if let Ok(data) = self
                            .controller
                            .load_telemetry_evaluation(self.analytics_hours)
                        {
                            self.analytics_data = Some(data);
                        }
                    }
                    if ui
                        .selectable_label(
                            self.show_about,
                            egui::RichText::new(&t.btn_about).strong(),
                        )
                        .clicked()
                    {
                        self.show_about = !self.show_about;
                        if self.show_about {
                            self.show_device_mgmt = false;
                            self.show_analytics = false;
                        }
                    }

                    ui.separator();
                    let (mode_label, mode_color) = if self.show_about {
                        (&t.mode_about.as_str(), ACCENT_BLUE)
                    } else if self.controller.is_locked {
                        (&t.mode_locked.as_str(), STATUS_WARN)
                    } else if self.nvr_form.is_some() || self.show_device_mgmt {
                        (&t.mode_nvr_config.as_str(), ACCENT_BLUE)
                    } else if self.playback_camera_id.is_some() {
                        (&t.mode_playback.as_str(), STATUS_WARN)
                    } else if self.view_draft.is_some() {
                        (&t.mode_view_editor.as_str(), ACCENT_BLUE)
                    } else {
                        (&t.mode_live.as_str(), STATUS_OK)
                    };
                    status_pill(ui, mode_label, mode_color);

                    let active_streams = self.live.active_stream_count();
                    let max_streams = self.controller.settings.max_active_streams;
                    let budget_color = if active_streams >= max_streams {
                        STATUS_WARN
                    } else {
                        TEXT_MUTED
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "{}: {active_streams}/{max_streams}",
                            t.streams_label
                        ))
                        .size(12.0)
                        .color(budget_color),
                    );
                    let transport = match self.controller.settings.rtsp_transport {
                        RtspTransport::Tcp => "RTSP/TCP",
                        RtspTransport::Udp => "RTSP/UDP",
                    };
                    status_pill(ui, transport, STATUS_MUTED);
                    if self.debug_enabled
                        && colored_small_button(ui, "DEBUG", STATUS_WARN).clicked()
                    {
                        self.show_debug_window = !self.show_debug_window;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("↻")
                            .on_hover_text(&t.btn_reload_langs)
                            .clicked()
                        {
                            self.i18n.reload();
                            self.apply_language_fonts(ctx);
                        }
                        for (code, short_lbl, full_name) in lang_choices.into_iter().rev() {
                            if ui
                                .selectable_label(current_lang == code, &short_lbl)
                                .on_hover_text(&full_name)
                                .clicked()
                            {
                                self.controller.set_ui_language(code, ctx);
                                self.apply_language_fonts(ctx);
                            }
                        }
                        ui.separator();
                        if ui.button(&t.btn_settings).clicked() {
                            self.settings_form = Some((
                                self.controller.settings.startup_view_id,
                                self.controller.settings.max_active_streams,
                                self.controller.settings.rtsp_transport,
                            ));
                        }
                        if colored_button(ui, &t.btn_backup_db, STATUS_WARN).clicked() {
                            self.controller.backup_database_now();
                        }
                        if primary_button(ui, &t.btn_add_nvr).clicked() {
                            self.show_about = false;
                            self.show_device_mgmt = false;
                            self.playback_camera_id = None;
                            self.playback.stop();
                            self.view_draft = None;
                            self.nvr_form = Some(NvrFormState::new_blank());
                        }
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = self.t();
        egui::Panel::left("device_tree_panel")
            .resizable(true)
            .default_size(320.0)
            .min_size(250.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&t.sec_saved_views)
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if colored_small_button(ui, &t.btn_new_view, STATUS_OK).clicked() {
                            let order = self.controller.views.len() as i64;
                            self.show_about = false;
                            self.show_device_mgmt = false;
                            self.playback_camera_id = None;
                            self.playback.stop();
                            self.view_draft = Some(ViewDraft::new_empty(
                                format!("{} {}", t.default_view_prefix, order + 1),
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
                    ui.label(
                        egui::RichText::new(&t.empty_saved_views)
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                } else {
                    for view in &views {
                        let is_active = active_id == Some(view.id);
                        let is_startup = startup_id == Some(view.id);
                        let card_fill = if is_active {
                            egui::Color32::from_rgba_unmultiplied(47, 129, 247, 28)
                        } else {
                            BG_SURFACE
                        };
                        let card_stroke = if is_active {
                            Stroke::new(1.0, ACCENT_BLUE)
                        } else {
                            Stroke::new(1.0, BORDER_SUBTLE)
                        };

                        egui::Frame::NONE
                            .fill(card_fill)
                            .stroke(card_stroke)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        let prefix = if is_startup { "★ " } else { "" };
                                        let label = format!("{prefix}{}", view.name);
                                        if ui
                                            .selectable_label(
                                                is_active,
                                                egui::RichText::new(label).strong(),
                                            )
                                            .clicked()
                                        {
                                            self.switch_to_view(view.id);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                status_pill(
                                                    ui,
                                                    &format!("{}ch", view.layout.count()),
                                                    if is_active {
                                                        ACCENT_BLUE
                                                    } else {
                                                        STATUS_MUTED
                                                    },
                                                );
                                            },
                                        );
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        if colored_small_button(ui, &t.btn_edit, STATUS_WARN)
                                            .clicked()
                                        {
                                            self.playback_camera_id = None;
                                            self.playback.stop();
                                            self.view_draft = Some(ViewDraft::from_saved(view));
                                            self.selected_slot = Some(0);
                                        }
                                        if colored_small_button(ui, &t.btn_dup, ACCENT_BLUE)
                                            .clicked()
                                        {
                                            self.controller.duplicate_view(
                                                view.id,
                                                format!("{} ({})", view.name, t.copy_suffix),
                                                ctx,
                                            );
                                        }
                                        if colored_small_button(
                                            ui,
                                            if is_startup { &t.btn_unpin } else { &t.btn_pin },
                                            if is_startup { STATUS_OK } else { STATUS_MUTED },
                                        )
                                        .clicked()
                                        {
                                            let next =
                                                if is_startup { None } else { Some(view.id) };
                                            self.controller.set_startup_view(next, ctx);
                                        }
                                        if colored_small_button(ui, &t.btn_del, STATUS_ERR)
                                            .clicked()
                                        {
                                            self.pending_delete_view =
                                                Some((view.id, view.name.clone()));
                                        }
                                    });
                                });
                            });
                    }
                }

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                ui.label(
                    egui::RichText::new(&t.sec_devices_cameras)
                        .size(11.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.tree_filter)
                        .hint_text(&t.filter_hint)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);

                let filter = self.tree_filter.trim().to_ascii_lowercase();
                let tree_snapshot = self.controller.tree.clone();
                let in_editor = self.view_draft.is_some();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    if tree_snapshot.is_empty() {
                        ui.label(
                            egui::RichText::new(&t.empty_nvrs)
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    }

                    let total_nvrs = tree_snapshot.len();
                    for (nvr_idx, group) in tree_snapshot.iter().enumerate() {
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

                        let (reach_label, reach_color) = match group.reachability {
                            DeviceReachability::Unknown => (&t.reach_cached, STATUS_MUTED),
                            DeviceReachability::Reachable => (&t.reach_online, STATUS_OK),
                            DeviceReachability::AuthError => (&t.reach_auth_err, STATUS_ERR),
                            DeviceReachability::Offline => (&t.reach_offline, STATUS_WARN),
                        };

                        let default_open = !filter.is_empty() || (total_nvrs <= 2 && nvr_idx == 0);
                        let header_id = ui.make_persistent_id(("nvr_tree_node", dev.id));
                        egui::CollapsingHeader::new(
                            egui::RichText::new(format!(
                                "{} ({}) · {}",
                                dev.name,
                                group.cameras.len(),
                                dev.host
                            ))
                            .strong(),
                        )
                        .id_salt(header_id)
                        .default_open(default_open)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                status_pill(ui, reach_label, reach_color);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}://{}:{} (RTSP :{})",
                                        dev.http_scheme.as_str(),
                                        dev.host,
                                        dev.http_port,
                                        dev.rtsp_port
                                    ))
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                                );
                            });

                            ui.horizontal_wrapped(|ui| {
                                if colored_small_button(ui, &t.btn_test, ACCENT_BLUE).clicked() {
                                    self.controller.test_device(dev.id, ctx);
                                }
                                if colored_small_button(ui, &t.btn_discover, STATUS_OK).clicked() {
                                    self.controller.discover_device(dev.id, ctx);
                                }
                                if colored_small_button(ui, &t.btn_add_cam, STATUS_OK).clicked() {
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
                                if colored_small_button(ui, &t.btn_edit, STATUS_WARN).clicked() {
                                    self.show_about = false;
                                    self.show_device_mgmt = false;
                                    self.playback_camera_id = None;
                                    self.playback.stop();
                                    self.view_draft = None;
                                    self.nvr_form = Some(NvrFormState::from_device(dev));
                                }
                                if colored_small_button(ui, &t.btn_del, STATUS_ERR).clicked() {
                                    self.controller.request_delete_preview(
                                        dev.id,
                                        dev.name.clone(),
                                        ctx,
                                    );
                                }
                            });

                            if !matching_cams.is_empty() {
                                ui.separator();
                            }

                            for cam in matching_cams {
                                let is_offline =
                                    !cam.enabled || cam.availability == Availability::Unavailable;
                                let (avail_icon, avail_color) = if !cam.enabled {
                                    ("⊘", STATUS_ERR)
                                } else {
                                    match cam.availability {
                                        Availability::Available => ("●", STATUS_OK),
                                        Availability::Unavailable => ("✕", STATUS_ERR),
                                        Availability::Unknown => ("◌", STATUS_MUTED),
                                    }
                                };
                                let label_text = if !cam.enabled {
                                    format!(
                                        "CH {}  {} [DISABLED]",
                                        cam.channel_id,
                                        cam.display_name()
                                    )
                                } else if cam.availability == Availability::Unavailable {
                                    format!(
                                        "CH {}  {} [OFFLINE]",
                                        cam.channel_id,
                                        cam.display_name()
                                    )
                                } else {
                                    format!("CH {}  {}", cam.channel_id, cam.display_name())
                                };
                                let label_rich = if is_offline {
                                    egui::RichText::new(label_text)
                                        .color(egui::Color32::from_rgb(235, 115, 115))
                                } else {
                                    egui::RichText::new(label_text).color(TEXT_PRIMARY)
                                };
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(avail_icon)
                                            .size(10.5)
                                            .color(avail_color),
                                    );
                                    let resp = ui.dnd_drag_source(
                                        ui.make_persistent_id(("cam_drag", cam.id)),
                                        DragPayload::Camera(cam.id),
                                        |ui| ui.selectable_label(false, label_rich),
                                    );
                                    if in_editor
                                        && resp.response.clicked()
                                        && let (Some(draft), Some(pos)) =
                                            (&mut self.view_draft, self.selected_slot)
                                    {
                                        let _ =
                                            draft.assign_camera(pos, cam.id, StreamQuality::Auto);
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if colored_small_button(ui, &t.btn_alias, STATUS_WARN)
                                                .clicked()
                                            {
                                                self.alias_form =
                                                    Some(RenameFormState::for_camera(cam));
                                            }
                                            if !in_editor
                                                && colored_small_button(ui, &t.btn_play, STATUS_OK)
                                                    .clicked()
                                            {
                                                let devs =
                                                    Arc::clone(&self.controller.devices_by_id);
                                                let cams =
                                                    Arc::clone(&self.controller.cameras_by_id);
                                                self.enter_playback(
                                                    cam.id, &devs, &cams, ctx, false,
                                                );
                                            }
                                        },
                                    );
                                });
                            }
                        });
                        ui.add_space(2.0);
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
        let t = self.t();
        let mut keep_open = true;

        egui::Frame::NONE
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(if draft.is_new {
                            &t.new_custom_view
                        } else {
                            &t.edit_custom_view
                        })
                        .strong()
                        .size(15.0),
                    );
                    ui.separator();
                    ui.label(&t.label_name);
                    let mut name_buf = draft.name.clone();
                    if ui
                        .add(egui::TextEdit::singleline(&mut name_buf).desired_width(180.0))
                        .changed()
                    {
                        draft.set_name(name_buf);
                    }

                    ui.separator();
                    ui.label(&t.label_grid);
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
                                Err(ViewError::ShrinkConfirmationRequired {
                                    dropped_count,
                                    ..
                                }) => {
                                    self.pending_shrink_confirm = Some((layout, dropped_count));
                                }
                                Err(_) => {}
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(&t.btn_cancel).clicked() {
                            keep_open = false;
                        }
                        if primary_button(ui, &t.btn_save_view).clicked() {
                            self.controller.save_view_draft(draft.clone(), ctx);
                            keep_open = false;
                        }
                    });
                });
                ui.label(
                    egui::RichText::new(&t.view_editor_hint)
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            });

        ui.add_space(8.0);

        let cols = draft.layout.cols();
        let rows = cols;
        let total = draft.layout.count() as usize;
        let gap = 6.0_f32;
        let avail = ui.available_size();
        let grid_w = avail.x.max((cols as f32) * 140.0);
        let grid_h = avail.y.max((rows as f32) * 96.0);
        let (grid_rect, _) =
            ui.allocate_exact_size(egui::vec2(grid_w, grid_h), egui::Sense::hover());

        let cell_w =
            ((grid_rect.width() - gap * (cols.saturating_sub(1) as f32)) / cols as f32).max(1.0);
        let cell_h =
            ((grid_rect.height() - gap * (rows.saturating_sub(1) as f32)) / rows as f32).max(1.0);

        for idx in 0..total {
            let row = idx / cols;
            let col = idx % cols;
            let x = grid_rect.min.x + col as f32 * (cell_w + gap);
            let y = grid_rect.min.y + row as f32 * (cell_h + gap);
            let cell_rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(cell_w, cell_h));
            let pos = idx as u8;
            let is_selected = self.selected_slot == Some(pos);
            let slot = draft.slot_at(pos).cloned();

            let mut cell_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(cell_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            cell_ui.set_clip_rect(cell_rect);

            let slot_cam = slot
                .as_ref()
                .and_then(|s| s.camera_id)
                .and_then(|cid| cameras.get(&cid));
            let cam_offline =
                slot_cam.is_some_and(|c| !c.enabled || c.availability == Availability::Unavailable);

            let frame = egui::Frame::NONE
                .fill(if cam_offline {
                    egui::Color32::from_rgb(36, 20, 24)
                } else {
                    BG_SURFACE
                })
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .stroke(if is_selected {
                    Stroke::new(2.0, ACCENT_BLUE)
                } else if cam_offline {
                    Stroke::new(1.0, STATUS_ERR)
                } else {
                    Stroke::new(1.0, BORDER_SUBTLE)
                });

            let (_, payload) = cell_ui.dnd_drop_zone::<DragPayload, _>(frame, |ui| {
                let inner_w = (cell_w - 16.0).max(40.0);
                let inner_h = (cell_h - 16.0).max(40.0);
                ui.set_min_size(egui::vec2(inner_w, inner_h));
                ui.set_max_size(egui::vec2(inner_w, inner_h));
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            is_selected,
                            egui::RichText::new(format!("{} {:02}", t.slot_prefix, pos + 1))
                                .size(11.5)
                                .strong(),
                        )
                        .clicked()
                    {
                        self.selected_slot = Some(pos);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slot.as_ref().and_then(|s| s.camera_id).is_some()
                            && ui.small_button("×").clicked()
                        {
                            let _ = draft.clear_slot(pos);
                        }
                    });
                });

                ui.add_space(4.0);
                let (cam_label, cam_color) = match slot.as_ref().and_then(|s| s.camera_id) {
                    Some(cid) => match cameras.get(&cid) {
                        Some(c) if !c.enabled => (
                            format!("⊘ CH {} · {} [DISABLED]", c.channel_id, c.display_name()),
                            egui::Color32::from_rgb(235, 115, 115),
                        ),
                        Some(c) if c.availability == Availability::Unavailable => (
                            format!("✕ CH {} · {} [OFFLINE]", c.channel_id, c.display_name()),
                            egui::Color32::from_rgb(235, 115, 115),
                        ),
                        Some(c) => (
                            format!("● CH {} · {}", c.channel_id, c.display_name()),
                            TEXT_PRIMARY,
                        ),
                        None => (format!("{} {cid}", t.missing_camera), STATUS_WARN),
                    },
                    None => (t.drop_or_click_cam.to_string(), TEXT_MUTED),
                };

                ui.dnd_drag_source(
                    ui.make_persistent_id(("slot_drag", pos)),
                    DragPayload::Slot(pos),
                    |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(cam_label).color(cam_color))
                                .truncate(),
                        );
                    },
                );

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    let current_q = slot.map(|s| s.quality).unwrap_or(StreamQuality::Auto);
                    ui.horizontal(|ui| {
                        for q in [StreamQuality::Auto, StreamQuality::Main, StreamQuality::Sub] {
                            let label = match q {
                                StreamQuality::Auto => &t.quality_auto,
                                StreamQuality::Main => &t.quality_main,
                                StreamQuality::Sub => &t.quality_sub,
                            };
                            if ui.selectable_label(current_q == q, label).clicked() {
                                let _ = draft.set_slot_quality(pos, q);
                            }
                        }
                    });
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
        }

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
            ctx.request_repaint();
        }

        let t = self.t();
        let Some(view) = self.controller.active_view().cloned() else {
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.heading(&t.welcome_title);
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(t.format_offline_summary(
                            self.controller.tree.len(),
                            self.controller.views.len(),
                        ))
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);
                    ui.label(&t.welcome_step_1);
                    ui.label(&t.welcome_step_2);
                    let saved_views = self.controller.views.clone();
                    if !saved_views.is_empty() {
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            for v in &saved_views {
                                let is_def = self.controller.settings.startup_view_id == Some(v.id);
                                let lbl = if is_def {
                                    format!("★ {} ({}ch)", v.name, v.layout.count())
                                } else {
                                    format!("{} ({}ch)", v.name, v.layout.count())
                                };
                                if colored_button(ui, &lbl, ACCENT_BLUE).clicked() {
                                    self.switch_to_view(v.id);
                                }
                            }
                        });
                    }
                });
            return;
        };

        let avail = ui.available_size();
        let cols = if self.fullscreen_slot.is_some() {
            1
        } else {
            view.layout.cols()
        };
        let rows = cols;
        let spacing = 2.0_f32;
        let bottom_bar_h = 34.0_f32;
        let grid_h = (avail.y - bottom_bar_h).max(100.0);
        let grid_w = avail.x.max(120.0);
        let cell_outer_w = ((grid_w - spacing * (cols as f32 - 1.0)) / cols as f32)
            .floor()
            .max(80.0);
        let cell_outer_h = ((grid_h - spacing * (rows as f32 - 1.0)) / rows as f32)
            .floor()
            .max(64.0);
        let frame_pad = 4.0_f32; // Margin::same(1)*2 + Stroke 1*2
        let tile_w = (cell_outer_w - frame_pad).max(64.0);
        let tile_h = (cell_outer_h - frame_pad).max(56.0);
        let video_w = tile_w.max(64.0) as i32;
        let video_h = tile_h.max(48.0) as i32;
        let due_reconnect = self.live.tick_and_render(ctx, frame, video_w, video_h);
        if !due_reconnect.is_empty() {
            self.controller.live_dirty = true;
        }

        let (grid_rect, _) =
            ui.allocate_exact_size(egui::vec2(grid_w, grid_h), egui::Sense::hover());

        if let Some(fs_pos) = self.fullscreen_slot {
            let slot_cam = view
                .slots
                .iter()
                .find(|s| s.position == fs_pos)
                .and_then(|s| s.camera_id);
            let cell_rect =
                egui::Rect::from_min_size(grid_rect.min, egui::vec2(cell_outer_w, cell_outer_h));
            ui.scope_builder(egui::UiBuilder::new().max_rect(cell_rect), |ui| {
                ui.set_clip_rect(cell_rect);
                self.render_live_tile(
                    ui, ctx, fs_pos, slot_cam, tile_w, tile_h, true, devices, cameras,
                );
            });
        } else {
            let total = view.layout.count() as usize;
            for idx in 0..total {
                let pos = idx as u8;
                let col = idx % cols;
                let row = idx / cols;
                let min_x = grid_rect.left() + (col as f32) * (cell_outer_w + spacing);
                let min_y = grid_rect.top() + (row as f32) * (cell_outer_h + spacing);
                let cell_rect = egui::Rect::from_min_size(
                    egui::pos2(min_x, min_y),
                    egui::vec2(cell_outer_w, cell_outer_h),
                );
                let slot_cam = view
                    .slots
                    .iter()
                    .find(|s| s.position == pos)
                    .and_then(|s| s.camera_id);
                ui.scope_builder(egui::UiBuilder::new().max_rect(cell_rect), |ui| {
                    ui.set_clip_rect(cell_rect);
                    self.render_live_tile(
                        ui, ctx, pos, slot_cam, tile_w, tile_h, false, devices, cameras,
                    );
                });
            }
        }

        // iVMS-4200 style compact bottom toolbar under the video grid
        ui.add_space(4.0);
        let views_list = self.controller.views.clone();
        let startup_view_id = self.controller.settings.startup_view_id;
        let is_default_view = startup_view_id == Some(view.id);

        let is_live_dirty = self.live_view_dirty == Some(view.id);
        ui.horizontal(|ui| {
            let selected_label = match (is_default_view, is_live_dirty) {
                (true, true) => format!("★ {} *", view.name),
                (true, false) => format!("★ {}", view.name),
                (false, true) => format!("{} *", view.name),
                (false, false) => view.name.clone(),
            };
            let mut next_view_id: Option<Uuid> = None;
            egui::ComboBox::from_id_salt("live_view_selector")
                .selected_text(egui::RichText::new(selected_label).size(13.0).strong())
                .show_ui(ui, |ui| {
                    for v in &views_list {
                        let is_def = startup_view_id == Some(v.id);
                        let item_label = if is_def {
                            format!("★ {} ({}ch)", v.name, v.layout.count())
                        } else {
                            format!("{} ({}ch)", v.name, v.layout.count())
                        };
                        if ui.selectable_label(v.id == view.id, item_label).clicked()
                            && v.id != view.id
                        {
                            next_view_id = Some(v.id);
                        }
                    }
                });
            if let Some(vid) = next_view_id {
                self.switch_to_view(vid);
            }

            status_pill(
                ui,
                &format!("{} {}", view.layout.count(), t.grid_suffix),
                ACCENT_BLUE,
            );
            if is_live_dirty {
                if colored_small_button(ui, &t.btn_save_view, STATUS_OK).clicked() {
                    let draft = ViewDraft::from_saved(&view);
                    if let Err(err) = self.controller.save_view_draft_blocking(&draft) {
                        self.controller.last_error = Some(err);
                    } else {
                        self.live_view_dirty = None;
                    }
                }
                if ui.small_button(&t.btn_discard_and_switch).clicked() {
                    self.live_view_dirty = None;
                    self.controller.reload_views_blocking();
                }
            }
            if colored_small_button(
                ui,
                if is_default_view {
                    &t.btn_is_default_view
                } else {
                    &t.btn_set_default_view
                },
                if is_default_view {
                    STATUS_OK
                } else {
                    STATUS_WARN
                },
            )
            .clicked()
            {
                let next = if is_default_view { None } else { Some(view.id) };
                self.controller.set_startup_view(next, ctx);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if colored_button(ui, &t.btn_reload, ACCENT_BLUE).clicked() {
                    self.controller.live_dirty = true;
                }
                if colored_button(ui, &t.btn_stop_all, STATUS_ERR).clicked() {
                    self.live.stop_all();
                }
                if colored_button(ui, &t.btn_edit_view, STATUS_WARN).clicked() {
                    self.view_draft = Some(ViewDraft::from_saved(&view));
                    self.selected_slot = Some(0);
                }
                if let Some(fs) = self.fullscreen_slot {
                    if primary_button(ui, &t.format_exit_fullscreen(fs + 1)).clicked() {
                        self.fullscreen_slot = None;
                        self.controller.live_dirty = true;
                    }
                } else if let Some(sel) = self.selected_live_slot
                    && colored_button(ui, &t.btn_full, ACCENT_BLUE).clicked()
                {
                    self.fullscreen_slot = Some(sel);
                    self.controller.live_dirty = true;
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_tile(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pos: u8,
        camera_id: Option<Uuid>,
        w: f32,
        h: f32,
        is_fullscreen: bool,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        let t = self.t();
        let status = self.live.slot_status(pos);
        let cam_title = camera_id
            .and_then(|id| cameras.get(&id))
            .map(|c| format!("CH {} · {}", c.channel_id, c.display_name()))
            .unwrap_or_else(|| format!("{} {}", t.slot_prefix, pos + 1));

        let is_selected = !is_fullscreen && self.selected_live_slot == Some(pos);
        let tile_stroke = if is_selected {
            Stroke::new(1.5, egui::Color32::from_rgb(224, 82, 82))
        } else {
            Stroke::new(1.0, BORDER_SUBTLE)
        };

        let tile_frame = egui::Frame::NONE
            .fill(BG_CANVAS)
            .stroke(tile_stroke)
            .corner_radius(CornerRadius::same(2))
            .inner_margin(Margin::same(1));

        let (tile_resp, dropped_payload) = ui.dnd_drop_zone::<DragPayload, _>(tile_frame, |ui| {
            ui.vertical(|ui| {
                ui.set_min_size(egui::vec2(w, h));
                ui.set_max_size(egui::vec2(w, h));

                let body_size = egui::vec2(w.max(64.0), h.max(48.0));
                let (tile_rect, _) = ui.allocate_exact_size(body_size, egui::Sense::hover());
                let is_hovered = ui
                    .ctx()
                    .pointer_hover_pos()
                    .is_some_and(|p| tile_rect.contains(p));

                if let SlotStatus::Active(ref key) = status
                    && let Some(tex_id) = self.live.session_texture_id(key)
                {
                    let img_resp = ui.put(
                        tile_rect,
                        egui::Image::new(egui::load::SizedTexture::new(tex_id, body_size))
                            .sense(egui::Sense::click()),
                    );
                    if img_resp.clicked() {
                        self.selected_live_slot = Some(pos);
                    }
                    if img_resp.double_clicked() {
                        if is_fullscreen {
                            self.fullscreen_slot = None;
                        } else {
                            self.fullscreen_slot = Some(pos);
                        }
                        self.controller.live_dirty = true;
                    }
                } else {
                    if matches!(
                        status,
                        SlotStatus::CameraUnavailable(_) | SlotStatus::MediaLibraryMissing(_)
                    ) {
                        ui.painter().rect_filled(
                            tile_rect,
                            0.0,
                            egui::Color32::from_rgb(34, 16, 20),
                        );
                    }
                    ui.scope_builder(egui::UiBuilder::new().max_rect(tile_rect), |ui| {
                        ui.centered_and_justified(|ui| {
                            let (msg, msg_color) = match status {
                                SlotStatus::Empty => {
                                    (format!("{cam_title}\n{}", t.slot_empty_body), TEXT_MUTED)
                                }
                                SlotStatus::CameraUnavailable(ref r) => (
                                    format!("✕ {cam_title}\n[OFFLINE] {r}"),
                                    egui::Color32::from_rgb(240, 115, 115),
                                ),
                                SlotStatus::BudgetExceeded => {
                                    (format!("{cam_title}\n{}", t.slot_budget_body), STATUS_WARN)
                                }
                                SlotStatus::MediaLibraryMissing(ref e) => {
                                    (format!("⚠ {cam_title}\n{e}"), STATUS_ERR)
                                }
                                SlotStatus::Active(_) => {
                                    (format!("{cam_title}\n{}", t.slot_connecting), TEXT_MUTED)
                                }
                            };
                            ui.label(egui::RichText::new(msg).size(12.0).color(msg_color));
                        });
                    });
                }

                // Show top info overlay & bottom control bar ONLY when mouse hovers this tile
                if is_hovered {
                    let overlay_bg = egui::Color32::from_rgba_unmultiplied(10, 14, 20, 200);
                    let top_h = 22.0_f32.min(h * 0.3);
                    let top_rect = egui::Rect::from_min_size(
                        tile_rect.min,
                        egui::vec2(tile_rect.width(), top_h),
                    );
                    ui.painter().rect_filled(top_rect, 0.0, overlay_bg);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(top_rect), |ui| {
                        ui.set_clip_rect(top_rect);
                        ui.horizontal_centered(|ui| {
                            ui.add_space(4.0);
                            if camera_id.is_some() {
                                ui.dnd_drag_source(
                                    ui.make_persistent_id(("live_slot_drag", pos)),
                                    DragPayload::Slot(pos),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&cam_title)
                                                    .size(11.0)
                                                    .strong()
                                                    .color(TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&cam_title)
                                            .size(11.0)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                            }
                            if let SlotStatus::Active(ref key) = status
                                && let Some((res, fps, kbps, _hw)) =
                                    self.live.session_overlay_info(key)
                            {
                                let q_lbl = match key.quality {
                                    crate::core::ResolvedQuality::Main => "Main",
                                    crate::core::ResolvedQuality::Sub => "Sub",
                                };
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{q_lbl} ({kbps}kbps, {res}, {fps:.0}fps)"
                                            ))
                                            .size(10.5)
                                            .color(TEXT_MUTED),
                                        );
                                    },
                                );
                            }
                        });
                    });

                    let bot_h = 24.0_f32.min(h * 0.35);
                    let bot_rect = egui::Rect::from_min_size(
                        egui::pos2(tile_rect.left(), tile_rect.bottom() - bot_h),
                        egui::vec2(tile_rect.width(), bot_h),
                    );
                    ui.painter().rect_filled(bot_rect, 0.0, overlay_bg);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(bot_rect), |ui| {
                        ui.set_clip_rect(bot_rect);
                        ui.horizontal_centered(|ui| {
                            ui.add_space(4.0);
                            match &status {
                                SlotStatus::Active(key) => {
                                    if let Some(state) = self.live.session_state(key) {
                                        let q_tag = match key.quality {
                                            crate::core::ResolvedQuality::Main => "MAIN",
                                            crate::core::ResolvedQuality::Sub => "SUB",
                                        };
                                        let (badge, color, tip) = match state {
                                            StreamLifecycleState::Playing { hwdec, .. } => (
                                                format!("LIVE · {q_tag}"),
                                                STATUS_OK,
                                                format!("LIVE · {q_tag} · {hwdec}"),
                                            ),
                                            StreamLifecycleState::Stale { last_frame_ms } => (
                                                format!("STALE @{last_frame_ms}ms"),
                                                STATUS_WARN,
                                                format!("STALE @{last_frame_ms}ms"),
                                            ),
                                            StreamLifecycleState::AuthError(_) => (
                                                t.slot_auth_err.to_string(),
                                                STATUS_ERR,
                                                t.slot_auth_err.to_string(),
                                            ),
                                            StreamLifecycleState::Reconnecting {
                                                attempt, ..
                                            } => (
                                                format!("RETRY #{attempt}"),
                                                STATUS_WARN,
                                                format!("RETRY #{attempt}"),
                                            ),
                                            other => (
                                                other.label().to_string(),
                                                ACCENT_BLUE,
                                                other.label().to_string(),
                                            ),
                                        };
                                        ui.scope(|ui| {
                                            status_pill(ui, &badge, color);
                                        })
                                        .response
                                        .on_hover_text(tip);
                                    }
                                }
                                SlotStatus::Empty => {
                                    status_pill(ui, &t.slot_empty_badge, STATUS_MUTED);
                                }
                                SlotStatus::CameraUnavailable(_) => {
                                    status_pill(ui, &t.slot_unavailable, STATUS_WARN);
                                }
                                SlotStatus::BudgetExceeded => {
                                    status_pill(ui, &t.slot_budget_cap, STATUS_ERR);
                                }
                                SlotStatus::MediaLibraryMissing(_) => {
                                    status_pill(ui, &t.slot_no_libmpv, STATUS_ERR);
                                }
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_space(4.0);
                                    let compact = w < 260.0;
                                    if matches!(status, SlotStatus::Active(_)) {
                                        let full_lbl =
                                            if compact { "⛶" } else { t.btn_full.as_str() };
                                        if !is_fullscreen
                                            && colored_small_button(ui, full_lbl, ACCENT_BLUE)
                                                .on_hover_text(&t.btn_full)
                                                .clicked()
                                        {
                                            self.fullscreen_slot = Some(pos);
                                            self.controller.live_dirty = true;
                                        }
                                        let play_lbl =
                                            if compact { "▶" } else { t.btn_play.as_str() };
                                        if let Some(cid) = camera_id
                                            && colored_small_button(ui, play_lbl, STATUS_OK)
                                                .on_hover_text(&t.btn_play)
                                                .clicked()
                                        {
                                            self.enter_playback(cid, devices, cameras, ctx, false);
                                        }
                                    }
                                },
                            );
                        });
                    });
                }
            });
        });
        if tile_resp.response.clicked() {
            self.selected_live_slot = Some(pos);
        }
        if let Some(payload) = dropped_payload
            && let Some(active_id) = self.controller.active_view_id
        {
            let changed = match *payload {
                DragPayload::Camera(cam_id) => self
                    .controller
                    .assign_live_slot_camera(active_id, pos, cam_id),
                DragPayload::Slot(src_pos) => {
                    self.controller.swap_live_slots(active_id, src_pos, pos)
                }
            };
            if changed {
                self.live_view_dirty = Some(active_id);
                self.selected_live_slot = Some(pos);
            }
        }
    }

    fn render_dialogs(&mut self, ctx: &egui::Context) {
        self.render_manual_cam_dialog(ctx);
        self.render_alias_dialog(ctx);
        self.render_settings_dialog(ctx);
        self.render_delete_dialog(ctx);

        let t = self.t();
        if let Some((target_layout, dropped_count)) = self.pending_shrink_confirm {
            egui::Window::new(&t.dlg_shrink_title)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(t.format_shrink_confirm(target_layout.count(), dropped_count));
                    ui.horizontal(|ui| {
                        if primary_button(ui, &t.btn_confirm_shrink).clicked() {
                            if let Some(draft) = &mut self.view_draft {
                                let _ = draft.resize_layout(target_layout, true);
                                if self
                                    .selected_slot
                                    .is_some_and(|s| s >= target_layout.count())
                                {
                                    self.selected_slot = Some(0);
                                }
                            }
                            self.pending_shrink_confirm = None;
                        }
                        if ui.button(&t.btn_cancel).clicked() {
                            self.pending_shrink_confirm = None;
                        }
                    });
                });
        }

        if let Some(target_view_id) = self.pending_unsaved_switch {
            egui::Window::new(&t.dlg_unsaved_title)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(&t.dlg_unsaved_msg);
                    ui.horizontal(|ui| {
                        if primary_button(ui, &t.btn_save_and_switch).clicked() {
                            if let Some(draft) = self.view_draft.take() {
                                let _ = self.controller.save_view_draft_blocking(&draft);
                            } else if let Some(dirty_id) = self.live_view_dirty.take()
                                && let Some(v) = self
                                    .controller
                                    .views
                                    .iter()
                                    .find(|v| v.id == dirty_id)
                                    .cloned()
                            {
                                let _ = self
                                    .controller
                                    .save_view_draft_blocking(&ViewDraft::from_saved(&v));
                            }
                            self.controller.active_view_id = Some(target_view_id);
                            self.controller.live_dirty = true;
                            self.pending_unsaved_switch = None;
                        }
                        if ui.button(&t.btn_discard_and_switch).clicked() {
                            self.view_draft = None;
                            if self.live_view_dirty.take().is_some() {
                                self.controller.reload_views_blocking();
                            }
                            self.controller.active_view_id = Some(target_view_id);
                            self.controller.live_dirty = true;
                            self.pending_unsaved_switch = None;
                        }
                        if ui.button(&t.btn_cancel).clicked() {
                            self.pending_unsaved_switch = None;
                        }
                    });
                });
        }

        if self.pending_close_confirm {
            egui::Window::new(&t.dlg_unsaved_title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(&t.dlg_unsaved_msg);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if primary_button(ui, &t.btn_save_and_switch).clicked() {
                            if let Some(draft) = self.view_draft.take() {
                                let _ = self.controller.save_view_draft_blocking(&draft);
                            } else if let Some(dirty_id) = self.live_view_dirty.take()
                                && let Some(v) = self
                                    .controller
                                    .views
                                    .iter()
                                    .find(|v| v.id == dirty_id)
                                    .cloned()
                            {
                                let _ = self
                                    .controller
                                    .save_view_draft_blocking(&ViewDraft::from_saved(&v));
                            }
                            self.pending_close_confirm = false;
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui.button(&t.btn_discard_and_switch).clicked() {
                            self.view_draft = None;
                            self.live_view_dirty = None;
                            self.pending_close_confirm = false;
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui.button(&t.btn_cancel).clicked() {
                            self.pending_close_confirm = false;
                        }
                    });
                });
        }

        if let Some((view_id, view_name)) = self.pending_delete_view.clone() {
            egui::Window::new(&t.dlg_del_view_title)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(t.format_delete_view_confirm(&view_name));
                    ui.horizontal(|ui| {
                        if primary_button(ui, &t.btn_confirm_delete).clicked() {
                            self.controller.delete_view(view_id, ctx);
                            if self.view_draft.as_ref().is_some_and(|d| d.id == view_id) {
                                self.view_draft = None;
                            }
                            self.pending_delete_view = None;
                        }
                        if ui.button(&t.btn_cancel).clicked() {
                            self.pending_delete_view = None;
                        }
                    });
                });
        }
    }

    fn render_nvr_page(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        let Some(mut form) = self.nvr_form.take() else {
            return;
        };
        let t = self.t();
        let mut keep_open = true;
        let title = if form.editing_id.is_some() {
            format!("{} — {}", t.edit_nvr_prefix, form.name)
        } else {
            t.add_new_nvr.to_string()
        };

        ui.horizontal(|ui| {
            if ui.button(&t.btn_back).clicked() {
                keep_open = false;
            }
            ui.label(egui::RichText::new(&title).size(16.0).strong());
            status_pill(ui, &t.mode_nvr_config, ACCENT_BLUE);
        });
        ui.add_space(8.0);

        egui::ScrollArea::vertical().show(ui, |ui| {
            // Card 1: Connection & Credentials
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(&t.sec_conn_creds)
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(8.0);

                    egui::Grid::new("nvr_page_form_grid")
                        .num_columns(2)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(&t.label_name);
                            ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(280.0));
                            ui.end_row();

                            ui.label(&t.label_host_ip);
                            ui.add(egui::TextEdit::singleline(&mut form.host).desired_width(280.0));
                            ui.end_row();

                            ui.label(&t.label_scheme);
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut form.scheme, HttpScheme::Http, "HTTP");
                                ui.radio_value(&mut form.scheme, HttpScheme::Https, "HTTPS");
                            });
                            ui.end_row();

                            ui.label(&t.label_http_port);
                            ui.add(
                                egui::TextEdit::singleline(&mut form.http_port)
                                    .desired_width(100.0),
                            );
                            ui.end_row();

                            ui.label(&t.label_rtsp_port);
                            ui.add(
                                egui::TextEdit::singleline(&mut form.rtsp_port)
                                    .desired_width(100.0),
                            );
                            ui.end_row();

                            ui.label(&t.label_username);
                            ui.add(
                                egui::TextEdit::singleline(&mut form.username).desired_width(220.0),
                            );
                            ui.end_row();

                            ui.label(&t.label_password);
                            ui.add(
                                egui::TextEdit::singleline(&mut form.password)
                                    .password(true)
                                    .desired_width(220.0),
                            );
                            ui.end_row();

                            ui.label(&t.label_enabled);
                            ui.checkbox(&mut form.enabled, &t.chk_allow_conn);
                            ui.end_row();
                        });

                    if form.editing_id.is_some() {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(&t.hint_keep_password)
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    }

                    if let Some(err) = &form.local_error {
                        ui.add_space(4.0);
                        ui.colored_label(STATUS_ERR, err);
                    }

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(&t.btn_test_conn).clicked() {
                            form.local_error = None;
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
                                _ => {
                                    form.local_error = Some(t.err_invalid_http_port.to_string());
                                }
                            }
                        }

                        if primary_button(ui, &t.btn_save_nvr).clicked() {
                            form.local_error = None;
                            let http_port = form.http_port.trim().parse::<u16>().unwrap_or(0);
                            let rtsp_port = form.rtsp_port.trim().parse::<u16>().unwrap_or(0);
                            let password = if form.password.is_empty() {
                                None
                            } else {
                                Some(SecretString::from(form.password.clone()))
                            };
                            let dev_id = form.editing_id.unwrap_or_else(Uuid::new_v4);
                            let upsert = DeviceUpsert {
                                id: dev_id,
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
                                    form.editing_id = Some(dev_id);
                                    form.password.clear();
                                    self.controller.save_device(upsert, ctx);
                                }
                                Err(e) => form.local_error = Some(e.to_string()),
                            }
                        }

                        if ui.button(&t.btn_save_discover).clicked() {
                            form.local_error = None;
                            let http_port = form.http_port.trim().parse::<u16>().unwrap_or(0);
                            let rtsp_port = form.rtsp_port.trim().parse::<u16>().unwrap_or(0);
                            let password = if form.password.is_empty() {
                                None
                            } else {
                                Some(SecretString::from(form.password.clone()))
                            };
                            let dev_id = form.editing_id.unwrap_or_else(Uuid::new_v4);
                            let upsert = DeviceUpsert {
                                id: dev_id,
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
                                    form.editing_id = Some(dev_id);
                                    form.password.clear();
                                    self.controller.save_device(upsert, ctx);
                                    self.controller.discover_device(dev_id, ctx);
                                }
                                Err(e) => form.local_error = Some(e.to_string()),
                            }
                        }

                        if ui.button(&t.btn_close).clicked() {
                            keep_open = false;
                        }
                    });
                });

            ui.add_space(10.0);

            // Card 2: Camera Inventory for this NVR
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    if let Some(dev_id) = form.editing_id {
                        if let Some(dev) = self.controller.devices_by_id.get(&dev_id) {
                            let model_txt = dev.model.as_deref().unwrap_or("-");
                            let fw_txt = dev.firmware.as_deref().unwrap_or("-");
                            let sn_txt = dev.serial.as_deref().unwrap_or("-");
                            ui.label(
                                egui::RichText::new(format!(
                                    "Model: {model_txt}   |   Firmware: {fw_txt}   |   S/N: {sn_txt}"
                                ))
                                .size(11.5)
                                .color(TEXT_MUTED),
                            );
                            ui.add_space(4.0);
                        }
                        let mut dev_cams: Vec<&Camera> =
                            cameras.values().filter(|c| c.device_id == dev_id).collect();
                        dev_cams.sort_by(|a, b| {
                            let na = a.channel_id.parse::<u64>().unwrap_or(u64::MAX);
                            let nb = b.channel_id.parse::<u64>().unwrap_or(u64::MAX);
                            na.cmp(&nb).then_with(|| a.channel_id.cmp(&b.channel_id))
                        });

                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} ({})",
                                    t.sec_cam_inventory,
                                    dev_cams.len()
                                ))
                                .size(11.5)
                                .strong()
                                .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button(&t.btn_manual_cam).clicked() {
                                        self.manual_form = Some(ManualCamFormState {
                                            device_id: dev_id,
                                            device_name: form.name.clone(),
                                            channel_id: String::new(),
                                            name: String::new(),
                                            main_stream_id: String::new(),
                                            sub_stream_id: String::new(),
                                            local_error: None,
                                        });
                                    }
                                    if primary_button(ui, &t.btn_discover_refresh).clicked() {
                                        self.controller.discover_device(dev_id, ctx);
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);

                        if dev_cams.is_empty() {
                            ui.label(egui::RichText::new(&t.empty_cam_inventory).color(TEXT_MUTED));
                        } else {
                            egui::Grid::new("nvr_camera_list_grid")
                                .num_columns(7)
                                .striped(true)
                                .spacing([14.0, 6.0])
                                .show(ui, |ui| {
                                    for h in [
                                        &t.col_ch,
                                        &t.col_name_alias,
                                        &t.col_main,
                                        &t.col_sub,
                                        &t.col_source,
                                        &t.col_status,
                                        &t.col_actions,
                                    ] {
                                        ui.label(
                                            egui::RichText::new(h)
                                                .size(11.5)
                                                .strong()
                                                .color(TEXT_MUTED),
                                        );
                                    }
                                    ui.end_row();

                                    for cam in dev_cams {
                                        ui.label(egui::RichText::new(&cam.channel_id).strong());
                                        ui.label(cam.display_name());
                                        ui.label(cam.main_stream_id.as_deref().unwrap_or("-"));
                                        ui.label(cam.sub_stream_id.as_deref().unwrap_or("-"));
                                        ui.label(cam.source.as_str());
                                        let (st_label, st_color) = match cam.availability {
                                            Availability::Available => {
                                                (&t.avail_available, STATUS_OK)
                                            }
                                            Availability::Unavailable => {
                                                (&t.avail_unavailable, STATUS_WARN)
                                            }
                                            Availability::Unknown => {
                                                (&t.avail_unknown, STATUS_MUTED)
                                            }
                                        };
                                        status_pill(ui, st_label, st_color);
                                        ui.horizontal(|ui| {
                                            if ui.small_button(&t.btn_alias).clicked() {
                                                self.alias_form =
                                                    Some(RenameFormState::for_camera(cam));
                                            }
                                            if ui.small_button(&t.btn_play).clicked() {
                                                let devs =
                                                    Arc::clone(&self.controller.devices_by_id);
                                                let cams =
                                                    Arc::clone(&self.controller.cameras_by_id);
                                                keep_open = false;
                                                self.enter_playback(
                                                    cam.id, &devs, &cams, ctx, false,
                                                );
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        }
                    } else {
                        ui.label(egui::RichText::new(&t.save_nvr_first_hint).color(TEXT_MUTED));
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
        let t = self.t();
        let mut keep_open = true;

        egui::Window::new(format!(
            "{} ({})",
            t.dlg_manual_cam_prefix, form.device_name
        ))
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            egui::Grid::new("manual_cam_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label(&t.label_channel_id);
                    ui.text_edit_singleline(&mut form.channel_id);
                    ui.end_row();

                    ui.label(&t.label_name);
                    ui.text_edit_singleline(&mut form.name);
                    ui.end_row();

                    ui.label(&t.label_main_stream_id);
                    ui.text_edit_singleline(&mut form.main_stream_id);
                    ui.end_row();

                    ui.label(&t.label_sub_stream_id);
                    ui.text_edit_singleline(&mut form.sub_stream_id);
                    ui.end_row();
                });

            if let Some(err) = &form.local_error {
                ui.colored_label(STATUS_ERR, err);
            }

            ui.horizontal(|ui| {
                if primary_button(ui, &t.btn_save).clicked() {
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
                if ui.button(&t.btn_cancel).clicked() {
                    keep_open = false;
                }
            });
        });

        if keep_open {
            self.manual_form = Some(form);
        }
    }

    fn render_alias_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.alias_form.take() else {
            return;
        };
        let t = self.t();
        let mut keep_open = true;

        egui::Window::new(format!("{} ({})", t.dlg_alias_prefix, form.orig_name))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(&t.label_alias_hint);
                ui.text_edit_singleline(&mut form.name_buf);
                ui.add_space(4.0);
                ui.checkbox(&mut form.sync_nvr, &t.chk_rename_sync_nvr);
                ui.add_enabled_ui(form.sync_nvr, |ui| {
                    ui.indent("rename_osd_indent", |ui| {
                        ui.checkbox(&mut form.sync_osd, &t.chk_rename_sync_osd);
                    });
                });
                ui.add_space(4.0);
                let can_save = !form.sync_nvr || !form.name_buf.trim().is_empty();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_save, egui::Button::new(&t.btn_save))
                        .clicked()
                    {
                        self.controller.rename_camera(
                            form.camera_id,
                            form.name_buf.clone(),
                            form.sync_nvr,
                            form.sync_osd,
                            ctx,
                        );
                        keep_open = false;
                    }
                    if ui.button(&t.btn_cancel).clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.alias_form = Some(form);
        }
    }

    fn render_settings_dialog(&mut self, ctx: &egui::Context) {
        let Some((mut startup_view_id, mut max_streams, mut transport)) = self.settings_form.take()
        else {
            return;
        };
        let t = self.t();
        let views_list = self.controller.views.clone();
        let current_lang = self.controller.settings.ui_language.clone();
        let lang_dir_display = self.i18n.dir().display().to_string();
        let lang_choices: Vec<(String, String)> = self
            .i18n
            .packs()
            .iter()
            .map(|p| (p.code.clone(), p.texts.language_name.clone()))
            .collect();
        let mut keep_open = true;

        egui::Window::new(&t.dlg_settings_title)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(&t.label_language);
                        ui.horizontal_wrapped(|ui| {
                            for (code, full_name) in &lang_choices {
                                if ui
                                    .selectable_label(current_lang == *code, full_name)
                                    .clicked()
                                {
                                    self.controller.set_ui_language(code.clone(), ctx);
                                    self.apply_language_fonts(ctx);
                                }
                            }
                            if ui.button(&t.btn_reload_langs).clicked() {
                                self.i18n.reload();
                                self.apply_language_fonts(ctx);
                            }
                        });
                        ui.end_row();

                        ui.label("");
                        ui.vertical(|ui| {
                            ui.small(&t.hint_language_dir);
                            ui.small(lang_dir_display);
                        });
                        ui.end_row();

                        ui.label(&t.label_startup_view);
                        let startup_text = startup_view_id
                            .and_then(|id| views_list.iter().find(|v| v.id == id))
                            .map(|v| format!("{} ({}ch)", v.name, v.layout.count()))
                            .unwrap_or_else(|| t.startup_view_none.clone());
                        egui::ComboBox::from_id_salt("settings_startup_view_combo")
                            .selected_text(startup_text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut startup_view_id,
                                    None,
                                    &t.startup_view_none,
                                );
                                for v in &views_list {
                                    ui.selectable_value(
                                        &mut startup_view_id,
                                        Some(v.id),
                                        format!("{} ({}ch)", v.name, v.layout.count()),
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(&t.label_max_streams);
                        ui.add(egui::DragValue::new(&mut max_streams).range(1..=64));
                        ui.end_row();

                        ui.label(&t.label_rtsp_transport);
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut transport, RtspTransport::Tcp, &t.tcp_default);
                            ui.radio_value(&mut transport, RtspTransport::Udp, "UDP");
                        });
                        ui.end_row();
                    });

                ui.separator();
                ui.label(
                    egui::RichText::new(&t.sec_security)
                        .size(11.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                let mode_text = match self.controller.crypto_mode {
                    CryptoMode::Automatic => &t.mode_auto_desc,
                    CryptoMode::Secure => &t.mode_secure_desc,
                };
                ui.label(mode_text);

                if !self.controller.is_locked {
                    egui::Grid::new("security_pw_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            if self.controller.crypto_mode == CryptoMode::Secure {
                                ui.label(&t.label_current_pw);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.security_cur_pw)
                                        .password(true),
                                );
                                ui.end_row();
                            }

                            ui.label(&t.label_new_pw);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.security_new_pw)
                                    .password(true),
                            );
                            ui.end_row();

                            ui.label(&t.label_confirm_pw);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.security_confirm_pw)
                                    .password(true),
                            );
                            ui.end_row();
                        });

                    if let Some((is_err, msg)) = &self.security_feedback {
                        ui.colored_label(if *is_err { STATUS_ERR } else { STATUS_OK }, msg);
                    }

                    ui.horizontal_wrapped(|ui| {
                        if self.controller.crypto_mode == CryptoMode::Automatic {
                            if primary_button(ui, &t.btn_set_master_pw).clicked() {
                                if self.security_new_pw != self.security_confirm_pw {
                                    self.security_feedback =
                                        Some((true, t.err_pw_mismatch.to_string()));
                                } else {
                                    let pw = SecretString::from(self.security_new_pw.clone());
                                    match self.controller.enable_secure_mode(pw) {
                                        Ok(()) => {
                                            self.security_new_pw.clear();
                                            self.security_confirm_pw.clear();
                                            self.security_feedback =
                                                Some((false, t.msg_master_enabled.to_string()));
                                        }
                                        Err(e) => self.security_feedback = Some((true, e)),
                                    }
                                }
                            }
                        } else {
                            if primary_button(ui, &t.btn_change_master_pw).clicked() {
                                if self.security_new_pw != self.security_confirm_pw {
                                    self.security_feedback =
                                        Some((true, t.err_new_pw_mismatch.to_string()));
                                } else {
                                    let cur = SecretString::from(self.security_cur_pw.clone());
                                    let next = SecretString::from(self.security_new_pw.clone());
                                    match self.controller.change_master_password(cur, next) {
                                        Ok(()) => {
                                            self.security_cur_pw.clear();
                                            self.security_new_pw.clear();
                                            self.security_confirm_pw.clear();
                                            self.security_feedback =
                                                Some((false, t.msg_master_updated.to_string()));
                                        }
                                        Err(e) => self.security_feedback = Some((true, e)),
                                    }
                                }
                            }
                            if ui.button(&t.btn_switch_auto_mode).clicked() {
                                let cur = SecretString::from(self.security_cur_pw.clone());
                                match self.controller.disable_secure_mode(cur) {
                                    Ok(()) => {
                                        self.security_cur_pw.clear();
                                        self.security_new_pw.clear();
                                        self.security_confirm_pw.clear();
                                        self.security_feedback =
                                            Some((false, t.msg_switched_auto.to_string()));
                                    }
                                    Err(e) => self.security_feedback = Some((true, e)),
                                }
                            }
                        }
                    });
                } else {
                    ui.small(&t.hint_unlock_first);
                }

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(&t.btn_backup_sqlite).clicked() {
                        self.controller.backup_database_now();
                    }
                    if ui.button(&t.btn_export_json).clicked() {
                        self.controller.export_config_json_now();
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    if primary_button(ui, &t.btn_save_settings).clicked() {
                        let new_settings = AppSettings {
                            startup_view_id,
                            max_active_streams: max_streams,
                            rtsp_transport: transport,
                            ui_language: self.controller.settings.ui_language.clone(),
                        };
                        self.controller.save_app_settings(new_settings, ctx);
                        keep_open = false;
                    }
                    if ui.button(&t.btn_close).clicked() {
                        keep_open = false;
                    }
                });
            });

        if keep_open {
            self.settings_form = Some((startup_view_id, max_streams, transport));
        }
    }

    fn render_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.controller.pending_delete.clone() else {
            return;
        };
        let t = self.t();

        egui::Window::new(&t.dlg_del_nvr_title)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(t.format_delete_nvr_confirm(&pending.device_name));
                if pending.affected_views.is_empty() {
                    ui.label(&t.dlg_del_nvr_no_views);
                } else {
                    ui.colored_label(STATUS_WARN, &t.dlg_del_nvr_affected);
                    for (_, view_name) in &pending.affected_views {
                        ui.label(format!("  • {view_name}"));
                    }
                }

                ui.horizontal(|ui| {
                    if primary_button(ui, &t.btn_confirm_delete).clicked() {
                        self.controller
                            .confirm_delete_device(pending.device_id, ctx);
                    }
                    if ui.button(&t.btn_cancel).clicked() {
                        self.controller.pending_delete = None;
                    }
                });
            });
    }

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
        let t = self.t();
        let cam = cameras.get(&cam_id);
        let dev = cam.and_then(|c| devices.get(&c.device_id));
        let pw = if self.playback.has_due_seek() {
            dev.and_then(|d| self.controller.decrypt_password_for_device(d.id))
        } else {
            None
        };
        let window = LocalDayWindow::from_date_and_tz(self.playback_date, &Local);

        ui.horizontal(|ui| {
            if ui.button(&t.btn_back_to_live).clicked() {
                self.exit_playback();
                return;
            }
            let title = cam
                .map(|c| format!("CH {} · {}", c.channel_id, c.display_name()))
                .unwrap_or_else(|| t.playback_fallback_title.to_string());
            ui.label(egui::RichText::new(title).size(15.0).strong());
            ui.separator();

            if ui.button("◀").clicked()
                && let Some(prev) = self.playback_date.pred_opt()
            {
                self.playback_date = prev;
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            ui.label(
                egui::RichText::new(self.playback_date.format("%Y-%m-%d").to_string()).strong(),
            );
            if ui.button("▶").clicked()
                && let Some(next) = self.playback_date.succ_opt()
            {
                self.playback_date = next;
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            if ui.button(&t.btn_today).clicked() {
                self.playback_date = Local::now().date_naive();
                self.enter_playback(cam_id, devices, cameras, ctx, false);
            }
            if ui.button(&t.btn_refresh).clicked() {
                self.enter_playback(cam_id, devices, cameras, ctx, true);
            }
            ui.separator();
            if primary_button(ui, &t.btn_play_pause).clicked() {
                self.playback.toggle_pause();
            }
            if ui.button(&t.btn_stop).clicked() {
                self.playback.stop();
            }

            let state_color = match &self.playback.state {
                PlaybackState::Playing { .. } => STATUS_OK,
                PlaybackState::Connecting | PlaybackState::Searching => ACCENT_BLUE,
                PlaybackState::NoRecording | PlaybackState::Gap { .. } | PlaybackState::Ended => {
                    STATUS_WARN
                }
                PlaybackState::SearchFailed(_) => STATUS_ERR,
                PlaybackState::Idle => STATUS_MUTED,
            };
            status_pill(ui, &self.playback.state.label(), state_color);
        });

        // Month calendar strip highlighting cached days with recordings
        if let (Some(c), Some(d)) = (cam, dev) {
            let now_inst = Instant::now();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(&t.label_calendar)
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
                for day in 1..=31 {
                    let Some(date) = NaiveDate::from_ymd_opt(
                        self.playback_date.year(),
                        self.playback_date.month(),
                        day,
                    ) else {
                        continue;
                    };
                    let tz_offset = LocalDayWindow::from_date_and_tz(date, &Local).map_or_else(
                        || Local::now().offset().local_minus_utc(),
                        |w| w.start_utc.with_timezone(&Local).offset().local_minus_utc(),
                    );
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
                    let text = if has_rec {
                        egui::RichText::new(format!("{day}•"))
                            .size(11.0)
                            .color(STATUS_OK)
                            .strong()
                    } else {
                        egui::RichText::new(format!("{day}")).size(11.0)
                    };
                    if ui.selectable_label(is_cur, text).clicked() {
                        self.playback_date = date;
                        self.enter_playback(cam_id, devices, cameras, ctx, false);
                    }
                }
            });
        }
        ui.add_space(4.0);

        let avail = ui.available_size();
        let video_h = (avail.y - 76.0).max(180.0);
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

        egui::Frame::NONE
            .fill(BG_CANVAS)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                if let Some(tex_id) = self.playback.texture_id() {
                    ui.image(egui::load::SizedTexture::new(
                        tex_id,
                        egui::vec2(avail.x.max(64.0), video_h),
                    ));
                } else {
                    ui.set_min_size(egui::vec2(avail.x.max(64.0), video_h));
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new(self.playback.state.label())
                                .size(14.0)
                                .color(TEXT_MUTED),
                        );
                    });
                }
            });

        ui.add_space(8.0);
        if let Some(win) = window {
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().max(120.0), 42.0),
                egui::Sense::click_and_drag(),
            );
            let painter = ui.painter_at(rect);
            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + 14.0),
                egui::pos2(rect.right(), rect.bottom()),
            );
            painter.rect_filled(bar_rect, 6.0, BG_SURFACE);
            painter.rect_stroke(
                bar_rect,
                6.0,
                Stroke::new(1.0, BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );

            // Hour tick labels
            for hour in [0, 4, 8, 12, 16, 20, 24] {
                let frac = hour as f32 / 24.0;
                let x = bar_rect.left() + bar_rect.width() * frac;
                painter.text(
                    egui::pos2(x.clamp(rect.left() + 14.0, rect.right() - 18.0), rect.top()),
                    egui::Align2::CENTER_TOP,
                    format!("{hour:02}:00"),
                    egui::FontId::proportional(10.0),
                    TEXT_MUTED,
                );
            }

            let spans = win.clip_segments(&self.playback.segments);
            for span in spans {
                let x0 = bar_rect.left() + bar_rect.width() * span.start_frac;
                let x1 = bar_rect.left() + bar_rect.width() * span.end_frac;
                let seg_rect = egui::Rect::from_min_max(
                    egui::pos2(x0, bar_rect.top() + 4.0),
                    egui::pos2(x1.max(x0 + 2.0), bar_rect.bottom() - 4.0),
                );
                painter.rect_filled(seg_rect, 3.0, STATUS_OK);
            }

            if let Some(cur) = self.playback.current_target_utc {
                let elapsed = (cur - win.start_utc).num_seconds() as f32;
                let frac = (elapsed / win.duration_secs as f32).clamp(0.0, 1.0);
                let x = bar_rect.left() + bar_rect.width() * frac;
                painter.line_segment(
                    [
                        egui::pos2(x, bar_rect.top()),
                        egui::pos2(x, bar_rect.bottom()),
                    ],
                    Stroke::new(2.0, STATUS_WARN),
                );
            }

            if (response.clicked() || response.dragged())
                && let Some(pos) = response.interact_pointer_pos()
            {
                let frac = ((pos.x - bar_rect.left()) / bar_rect.width()).clamp(0.0, 1.0);
                let target_utc = win.utc_at_fraction(frac);
                self.playback.queue_seek(target_utc);
            }
        }
    }
}

impl eframe::App for HikViewApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.theme_applied {
            let preferred = self.t().preferred_fonts();
            theme::apply_surveillance_theme(&ctx, &preferred);
            if let Ok(icon) = eframe::icon_data::from_png_bytes(LOGO_PNG) {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                self.logo_tex =
                    Some(ctx.load_texture("hikview_logo", img, egui::TextureOptions::LINEAR));
            }
            if let Some(gl) = frame.gl() {
                // SAFETY: Active GL thread in eframe `ui()`.
                let (vendor, renderer, version) = unsafe {
                    (
                        gl.get_parameter_string(glow::VENDOR),
                        gl.get_parameter_string(glow::RENDERER),
                        gl.get_parameter_string(glow::VERSION),
                    )
                };
                let info = format!("{vendor} | {renderer} | {version}");
                if self.debug_enabled {
                    tracing::info!(
                        gl = %info,
                        nvrs = self.controller.tree.len(),
                        cameras = self.controller.cameras_by_id.len(),
                        views = self.controller.views.len(),
                        max_active_streams = self.controller.settings.max_active_streams,
                        rtsp_transport = self.controller.settings.rtsp_transport.as_str(),
                        ui_language = %self.controller.settings.ui_language,
                        "HikView debug environment snapshot"
                    );
                }
                self.gl_info = Some(info);
            }
            self.controller.sync_all_devices_background(&ctx);
            self.theme_applied = true;
        }

        if self.debug_enabled && self.last_debug_log_at.elapsed() >= Duration::from_secs(10) {
            self.last_debug_log_at = Instant::now();
            self.log_debug_snapshot();
        }
        if self.debug_enabled && self.show_debug_window {
            self.render_debug_window(&ctx);
        }

        self.controller.poll_events();

        if !self.allow_close
            && ctx.input(|i| i.viewport().close_requested())
            && (self.live_view_dirty.is_some() || self.view_draft.as_ref().is_some_and(|d| d.dirty))
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending_close_confirm = true;
        }

        if let Some(key_err) = self.controller.key_error.clone() {
            let t = self.t();
            egui::Panel::top("key_recovery_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    status_pill(ui, &t.key_recovery_badge, STATUS_ERR);
                    ui.colored_label(STATUS_ERR, key_err);
                    if primary_button(ui, &t.btn_reset_master_key).clicked() {
                        self.controller.explicit_reset_credentials(&ctx);
                    }
                });
            });
        }

        self.render_top_bar(ui, &ctx);

        egui::Panel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&self.controller.status_line)
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                    if let Some(err) = &self.controller.last_error {
                        ui.separator();
                        ui.label(egui::RichText::new(err).size(11.5).color(STATUS_ERR));
                    }
                });
            });

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::B)) {
            self.sidebar_visible = !self.sidebar_visible;
        }

        if self.controller.telemetry_cfg.enabled
            && self.last_db_telemetry_at.elapsed()
                >= Duration::from_secs(self.controller.telemetry_cfg.interval_secs)
        {
            self.last_db_telemetry_at = Instant::now();
            let metrics = self.live.session_metrics();
            self.controller
                .record_telemetry_sample(&metrics, self.controller.telemetry_cfg.interval_secs);

            let today_utc = chrono::Utc::now().date_naive();
            if today_utc != self.last_rollup_day {
                self.last_rollup_day = today_utc;
                tracing::info!(
                    retention_days = self.controller.telemetry_cfg.retention_days,
                    "Daily date rollover detected; running rolling telemetry rollup & purge"
                );
                self.controller
                    .rollup_and_purge_telemetry_async(self.controller.telemetry_cfg.retention_days);
            }
        }

        if self.sidebar_visible
            && !self.show_device_mgmt
            && !self.show_analytics
            && !self.show_about
        {
            self.render_sidebar(ui, &ctx);
        }
        self.render_dialogs(&ctx);

        let devices = Arc::clone(&self.controller.devices_by_id);
        let cameras = Arc::clone(&self.controller.cameras_by_id);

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

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG_CANVAS).inner_margin(Margin::same(
                if self.show_about
                    || self.show_device_mgmt
                    || self.show_analytics
                    || self.nvr_form.is_some()
                {
                    10
                } else {
                    4
                },
            )))
            .show(ui, |ui| {
                if self.show_about {
                    self.render_about_page(ui);
                } else if self.controller.is_locked {
                    self.render_lock_screen(ui, &ctx);
                } else if self.nvr_form.is_some() {
                    self.render_nvr_page(ui, &ctx, &cameras);
                } else if self.show_device_mgmt {
                    self.render_device_mgmt_page(ui, &ctx);
                } else if self.show_analytics {
                    self.render_analytics_page(ui, &devices, &cameras);
                } else if let Some(cam_id) = self.playback_camera_id {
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
    fn log_debug_snapshot(&mut self) {
        let snap = self.live.diagnostics_snapshot();
        let metrics = self.live.session_metrics();
        let total_bitrate_kbps: i64 = metrics.iter().map(|m| m.bitrate_kbps).sum();
        let total_mbps = total_bitrate_kbps as f64 / 1000.0;
        let est_mb_per_s = total_bitrate_kbps as f64 / 8000.0;
        if let Some(res) = self.resource_sampler.sample() {
            self.latest_resources = Some(res);
            self.last_resource_ui_at = Instant::now();
        }
        let (proc_cpu, sys_cpu, ram_mb, priv_mb, sys_ram) = self
            .latest_resources
            .map(|r| {
                (
                    r.proc_cpu_pct,
                    r.sys_cpu_pct,
                    r.proc_ram_mb,
                    r.proc_private_mb,
                    r.sys_ram_used_pct,
                )
            })
            .unwrap_or((0.0, 0.0, 0.0, 0.0, 0));
        tracing::info!(
            active = snap.active_streams,
            playing = snap.playing_streams,
            stale = snap.stale_streams,
            reconnecting = snap.reconnecting_streams,
            auth_err = snap.auth_error_streams,
            total_bitrate_kbps,
            total_mbps = format_args!("{total_mbps:.2}"),
            est_mb_per_s = format_args!("{est_mb_per_s:.2}"),
            proc_cpu_pct = format_args!("{proc_cpu:.1}"),
            sys_cpu_pct = format_args!("{sys_cpu:.1}"),
            ram_mb = format_args!("{ram_mb:.1}"),
            private_mb = format_args!("{priv_mb:.1}"),
            sys_ram_pct = sys_ram,
            nvrs = self.controller.tree.len(),
            cameras = self.controller.cameras_by_id.len(),
            views = self.controller.views.len(),
            "HikView periodic debug telemetry"
        );
        for m in metrics {
            tracing::debug!(
                slots = ?m.slots,
                url = %m.url,
                state = %m.state,
                codec = %m.codec,
                res = %m.resolution,
                hwdec = %m.hwdec,
                fps = format_args!("{:.1}", m.fps),
                bitrate_kbps = m.bitrate_kbps,
                frames = m.frames_rendered,
                connect_ms = ?m.connect_ms,
                "Stream telemetry"
            );
        }
    }

    fn render_debug_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_debug_window;
        if open
            && (self.latest_resources.is_none()
                || self.last_resource_ui_at.elapsed() >= Duration::from_secs(2))
        {
            if let Some(res) = self.resource_sampler.sample() {
                self.latest_resources = Some(res);
            }
            self.last_resource_ui_at = Instant::now();
        }
        let snap = self.live.diagnostics_snapshot();
        let metrics = self.live.session_metrics();
        let total_bitrate_kbps: i64 = metrics.iter().map(|m| m.bitrate_kbps).sum();
        let total_mbps = total_bitrate_kbps as f64 / 1000.0;

        egui::Window::new("Debug Telemetry")
            .open(&mut open)
            .resizable(true)
            .default_width(760.0)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "v{APP_VERSION} ({}/{})",
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ));
                    ui.separator();
                    if let Some(gl) = &self.gl_info {
                        ui.small(format!("GL: {gl}"));
                    }
                });
                if let Some(err) = self.live.lib_error() {
                    ui.colored_label(STATUS_ERR, format!("libmpv: {err}"));
                } else {
                    ui.small("libmpv: loaded OK");
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    status_pill(
                        ui,
                        &format!(
                            "Active: {}/{}",
                            snap.active_streams, self.controller.settings.max_active_streams
                        ),
                        ACCENT_BLUE,
                    );
                    status_pill(ui, &format!("Playing: {}", snap.playing_streams), STATUS_OK);
                    status_pill(ui, &format!("Stale: {}", snap.stale_streams), STATUS_WARN);
                    status_pill(
                        ui,
                        &format!("Retry: {}", snap.reconnecting_streams),
                        STATUS_WARN,
                    );
                    status_pill(
                        ui,
                        &format!("AuthErr: {}", snap.auth_error_streams),
                        STATUS_ERR,
                    );
                    status_pill(
                        ui,
                        &format!("Traffic: {total_bitrate_kbps} kbps ({total_mbps:.2} Mbps)"),
                        ACCENT_BLUE,
                    );
                    if let Some(res) = self.latest_resources {
                        status_pill(
                            ui,
                            &format!(
                                "CPU: {:.1}% (Sys {:.1}%)",
                                res.proc_cpu_pct, res.sys_cpu_pct
                            ),
                            if res.proc_cpu_pct >= 25.0 {
                                STATUS_WARN
                            } else {
                                STATUS_OK
                            },
                        );
                        status_pill(
                            ui,
                            &format!(
                                "RAM: {:.0} MB (Priv {:.0} MB | Sys {}%)",
                                res.proc_ram_mb, res.proc_private_mb, res.sys_ram_used_pct
                            ),
                            ACCENT_BLUE,
                        );
                    }
                    if colored_small_button(ui, "Log Snapshot Now", ACCENT_BLUE).clicked() {
                        self.log_debug_snapshot();
                    }
                });
                ui.add_space(6.0);

                if metrics.is_empty() {
                    ui.label(egui::RichText::new("No active live streams.").color(TEXT_MUTED));
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            egui::Grid::new("debug_telemetry_grid")
                                .num_columns(8)
                                .striped(true)
                                .spacing([12.0, 4.0])
                                .show(ui, |ui| {
                                    for h in [
                                        "Slots",
                                        "State",
                                        "Codec",
                                        "Res",
                                        "hwdec",
                                        "Bitrate",
                                        "FPS / Frames",
                                        "Connect",
                                    ] {
                                        ui.strong(h);
                                    }
                                    ui.end_row();
                                    for m in &metrics {
                                        ui.label(format!("{:?}", m.slots));
                                        ui.label(&m.state);
                                        ui.label(&m.codec);
                                        ui.label(&m.resolution);
                                        ui.label(&m.hwdec);
                                        ui.label(format!("{} kbps", m.bitrate_kbps));
                                        ui.label(format!(
                                            "{:.1} fps ({})",
                                            m.fps, m.frames_rendered
                                        ));
                                        ui.label(
                                            m.connect_ms
                                                .map(|ms| format!("{ms}ms"))
                                                .unwrap_or_else(|| "-".to_string()),
                                        );
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
        self.show_debug_window = open;
    }

    fn render_analytics_page(
        &mut self,
        ui: &mut egui::Ui,
        devices: &HashMap<Uuid, Device>,
        cameras: &HashMap<Uuid, Camera>,
    ) {
        let mut need_reload = self.analytics_data.is_none();

        ui.horizontal_wrapped(|ui| {
            for (hours, label) in [(1, "1h"), (24, "24h"), (168, "7d")] {
                if ui
                    .selectable_label(self.analytics_hours == hours, label)
                    .clicked()
                {
                    self.analytics_hours = hours;
                    need_reload = true;
                }
            }
            if colored_button(ui, "Refresh", ACCENT_BLUE).clicked() {
                need_reload = true;
            }
            if colored_button(ui, "Rollup & Purge Old Details", STATUS_WARN).clicked() {
                match self
                    .controller
                    .rollup_and_purge_telemetry_now(self.controller.telemetry_cfg.retention_days)
                {
                    Ok((cam_del, sys_del)) => {
                        self.controller.status_line = format!(
                            "Rolled up & purged {cam_del} camera / {sys_del} system detail samples"
                        );
                        need_reload = true;
                    }
                    Err(err) => {
                        self.controller.last_error = Some(err);
                    }
                }
            }
        });

        if need_reload {
            match self
                .controller
                .load_telemetry_evaluation(self.analytics_hours)
            {
                Ok(data) => self.analytics_data = Some(data),
                Err(err) => self.controller.last_error = Some(err),
            }
        }

        ui.add_space(8.0);
        let Some(report) = &self.analytics_data else {
            ui.label(egui::RichText::new("No telemetry data yet.").color(TEXT_MUTED));
            return;
        };
        let sys = &report.system;
        let nvr_rows = &report.nvrs;
        let rows = &report.cameras;

        // Summary KPI strip
        egui::Frame::NONE
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    status_pill(
                        ui,
                        &format!(
                            "Auto-record: {} ({}s) · Rolling: {}d (daily sum saved)",
                            if self.controller.telemetry_cfg.enabled {
                                "ON"
                            } else {
                                "OFF"
                            },
                            self.controller.telemetry_cfg.interval_secs,
                            self.controller.telemetry_cfg.retention_days,
                        ),
                        STATUS_MUTED,
                    );
                    status_pill(ui, &format!("Samples: {}", sys.sample_count), STATUS_MUTED);
                    status_pill(
                        ui,
                        &format!(
                            "Avg Traffic: {:.0} kbps ({:.2} Mbps)",
                            sys.avg_bitrate_kbps, sys.avg_mbps
                        ),
                        ACCENT_BLUE,
                    );
                    status_pill(
                        ui,
                        &format!(
                            "Peak Traffic: {} kbps ({:.2} Mbps / {:.2} MB/s)",
                            sys.peak_bitrate_kbps, sys.peak_mbps, sys.peak_est_mb_per_s
                        ),
                        STATUS_WARN,
                    );
                    status_pill(
                        ui,
                        &format!(
                            "Est. Volume: {:.1} MB ({:.2} GB)",
                            sys.total_est_mb,
                            sys.total_est_mb / 1024.0
                        ),
                        STATUS_OK,
                    );
                });
            });

        ui.add_space(8.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            // 1. NVR Summary (Sum theo Đầu ghi)
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.strong("NVR Summary (Đánh giá tổng hợp theo Đầu ghi)");
                    ui.add_space(6.0);
                    if nvr_rows.is_empty() {
                        ui.label(
                            egui::RichText::new("No NVR telemetry samples in this window yet.")
                                .color(TEXT_MUTED),
                        );
                    } else {
                        egui::Grid::new("nvr_analytics_grid")
                            .num_columns(9)
                            .striped(true)
                            .spacing([14.0, 6.0])
                            .show(ui, |ui| {
                                for h in [
                                    "NVR",
                                    "Host",
                                    "Streams",
                                    "Avg kbps",
                                    "Avg Mbps / MB/s",
                                    "Peak kbps",
                                    "Est. Volume",
                                    "Avg FPS / Uptime",
                                    "Evaluation",
                                ] {
                                    ui.strong(h);
                                }
                                ui.end_row();

                                for n in nvr_rows {
                                    let (nvr_name, nvr_host) = devices
                                        .get(&n.device_id)
                                        .map(|d| (d.name.as_str(), d.host.as_str()))
                                        .unwrap_or(("Unknown", "-"));
                                    ui.label(nvr_name);
                                    ui.label(nvr_host);
                                    ui.label(format!("{}", n.stream_count));
                                    ui.label(format!("{:.0}", n.sum_avg_bitrate_kbps));
                                    ui.label(format!(
                                        "{:.2} Mbps · {:.3} MB/s",
                                        n.sum_avg_mbps, n.sum_est_mb_per_s
                                    ));
                                    ui.label(format!("{}", n.peak_sum_bitrate_kbps));
                                    ui.label(format!(
                                        "{:.1} MB ({:.2} GB)",
                                        n.total_est_mb,
                                        n.total_est_mb / 1024.0
                                    ));
                                    ui.label(format!("{:.1} fps · {:.1}%", n.avg_fps, n.uptime_pct));

                                    let (eval_lbl, eval_col) =
                                        if n.uptime_pct < TELEMETRY_UNSTABLE_UPTIME_PCT {
                                            ("Unstable (<95%)", STATUS_ERR)
                                        } else if n.sum_avg_mbps > TELEMETRY_HIGH_NVR_MBPS {
                                            ("High Bandwidth", STATUS_WARN)
                                        } else if n.avg_fps > 0.0 && n.avg_fps < TELEMETRY_LOW_FPS {
                                            ("Low FPS", STATUS_WARN)
                                        } else {
                                            ("Healthy", STATUS_OK)
                                        };
                                    status_pill(ui, eval_lbl, eval_col);
                                    ui.end_row();
                                }
                            });
                    }
                });

            ui.add_space(8.0);
            // 2. Per-Camera Evaluation
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.strong("Per-Camera Evaluation (Chi tiết từng Camera)");
                    ui.add_space(6.0);
                    if rows.is_empty() {
                        ui.label(
                            egui::RichText::new(format!(
                                "No per-camera telemetry samples in this window yet. Keep Live View open for {}s.",
                                self.controller.telemetry_cfg.interval_secs
                            ))
                            .color(TEXT_MUTED),
                        );
                        return;
                    }

                    egui::Grid::new("camera_analytics_grid")
                        .num_columns(9)
                        .striped(true)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            for h in [
                                "NVR",
                                "Camera / CH",
                                "Profile",
                                "Codec / Res",
                                "Avg kbps",
                                "Peak kbps",
                                "Est. MB",
                                "Avg FPS / Uptime",
                                "Evaluation",
                            ] {
                                ui.strong(h);
                            }
                            ui.end_row();

                            for r in rows {
                                let nvr_name = devices
                                    .get(&r.device_id)
                                    .map(|d| d.name.as_str())
                                    .unwrap_or("Unknown");
                                let cam_name = r
                                    .camera_id
                                    .and_then(|cid| cameras.get(&cid))
                                    .map(|c| format!("CH {} · {}", c.channel_id, c.display_name()))
                                    .unwrap_or_else(|| format!("CH {}", r.channel_id));

                                ui.label(nvr_name);
                                ui.label(cam_name);
                                ui.label(r.quality.to_ascii_uppercase());
                                ui.label(format!("{} · {}", r.codec, r.resolution));
                                ui.label(format!("{:.0}", r.avg_bitrate_kbps));
                                ui.label(format!("{}", r.peak_bitrate_kbps));
                                ui.label(format!("{:.1}", r.total_est_mb));
                                ui.label(format!("{:.1} fps · {:.1}%", r.avg_fps, r.uptime_pct));

                                let (eval_lbl, eval_col) =
                                    if r.uptime_pct < TELEMETRY_UNSTABLE_UPTIME_PCT {
                                        ("Unstable (<95%)", STATUS_ERR)
                                    } else if r.quality == "sub"
                                        && r.avg_bitrate_kbps > TELEMETRY_HIGH_SUB_BITRATE_KBPS
                                    {
                                        ("High Sub Bitrate", STATUS_WARN)
                                    } else if r.avg_fps > 0.0 && r.avg_fps < TELEMETRY_LOW_FPS {
                                        ("Low FPS", STATUS_WARN)
                                    } else {
                                        ("Healthy", STATUS_OK)
                                    };
                                status_pill(ui, eval_lbl, eval_col);
                                ui.end_row();
                            }
                        });
                });
        });
    }

    fn render_device_mgmt_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = self.t();
        let tree_snapshot = self.controller.tree.clone();
        let filter = self.dev_mgmt_filter.trim().to_ascii_lowercase();

        ui.horizontal(|ui| {
            if primary_button(ui, &t.btn_add_nvr).clicked() {
                self.nvr_form = Some(NvrFormState::new_blank());
            }
            if colored_button(ui, &t.btn_test_all, STATUS_OK).clicked() {
                for group in &tree_snapshot {
                    self.controller.test_device(group.device.id, ctx);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.dev_mgmt_filter)
                        .hint_text(&t.filter_hint)
                        .desired_width(220.0),
                );
                ui.label(
                    egui::RichText::new(format!("{} ({})", t.total_prefix, tree_snapshot.len()))
                        .color(TEXT_MUTED),
                );
            });
        });
        ui.add_space(8.0);

        egui::Frame::NONE
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                if tree_snapshot.is_empty() {
                    ui.label(egui::RichText::new(&t.empty_nvrs).color(TEXT_MUTED));
                    return;
                }

                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("device_mgmt_table_grid")
                        .num_columns(6)
                        .striped(true)
                        .spacing([18.0, 8.0])
                        .show(ui, |ui| {
                            for h in [
                                &t.col_nvr_name,
                                &t.col_address,
                                &t.col_ports,
                                &t.col_cameras,
                                &t.col_status,
                                &t.col_actions,
                            ] {
                                ui.label(
                                    egui::RichText::new(h).size(12.0).strong().color(TEXT_MUTED),
                                );
                            }
                            ui.end_row();

                            for group in &tree_snapshot {
                                let dev = &group.device;
                                if !filter.is_empty()
                                    && !dev.name.to_ascii_lowercase().contains(&filter)
                                    && !dev.host.to_ascii_lowercase().contains(&filter)
                                {
                                    continue;
                                }

                                ui.label(egui::RichText::new(&dev.name).strong());
                                ui.label(format!("{}://{}", dev.http_scheme.as_str(), dev.host));
                                ui.label(format!(
                                    "HTTP :{} / RTSP :{}",
                                    dev.http_port, dev.rtsp_port
                                ));
                                ui.label(format!("{}", group.cameras.len()));

                                let (reach_label, reach_color) = match group.reachability {
                                    DeviceReachability::Unknown => (&t.reach_cached, STATUS_MUTED),
                                    DeviceReachability::Reachable => (&t.reach_online, STATUS_OK),
                                    DeviceReachability::AuthError => {
                                        (&t.reach_auth_err, STATUS_ERR)
                                    }
                                    DeviceReachability::Offline => (&t.reach_offline, STATUS_WARN),
                                };
                                status_pill(ui, reach_label, reach_color);

                                ui.horizontal(|ui| {
                                    if colored_small_button(ui, &t.btn_edit, STATUS_WARN).clicked()
                                    {
                                        self.nvr_form = Some(NvrFormState::from_device(dev));
                                    }
                                    if colored_small_button(ui, &t.btn_test, ACCENT_BLUE).clicked()
                                    {
                                        self.controller.test_device(dev.id, ctx);
                                    }
                                    if colored_small_button(ui, &t.btn_discover, STATUS_OK)
                                        .clicked()
                                    {
                                        self.controller.discover_device(dev.id, ctx);
                                    }
                                    if colored_small_button(ui, &t.btn_del, STATUS_ERR).clicked() {
                                        self.controller.request_delete_preview(
                                            dev.id,
                                            dev.name.clone(),
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
            });
    }

    fn render_about_page(&mut self, ui: &mut egui::Ui) {
        let t = self.t();
        ui.horizontal(|ui| {
            if ui.button(&t.btn_back).clicked() {
                self.show_about = false;
            }
            ui.label(egui::RichText::new(&t.about_title).size(16.0).strong());
        });
        ui.add_space(12.0);

        egui::Frame::NONE
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(24))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.image(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(56.0, 56.0),
                        ));
                        ui.add_space(8.0);
                    }
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("HikView")
                                    .size(22.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            status_pill(ui, &format!("v{APP_VERSION}"), ACCENT_BLUE);
                            status_pill(ui, &format!("Build #{BUILD_NUMBER}"), STATUS_OK);
                        });
                        ui.label(egui::RichText::new(&t.about_subtitle).color(TEXT_MUTED));
                    });
                });
                ui.add_space(16.0);
                ui.separator();
                ui.add_space(12.0);

                ui.label(
                    egui::RichText::new(&t.sec_author_project)
                        .size(11.5)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);

                egui::Grid::new("about_author_grid")
                    .num_columns(2)
                    .spacing([18.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(&t.label_author).color(TEXT_MUTED));
                        ui.label(egui::RichText::new("Nguyễn Ngọc Tú").strong());
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_email).color(TEXT_MUTED));
                        ui.hyperlink_to("ngoctuct@gmail.com", "mailto:ngoctuct@gmail.com");
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_github).color(TEXT_MUTED));
                        ui.hyperlink_to("https://github.com/nntu/", "https://github.com/nntu/");
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_repo).color(TEXT_MUTED));
                        ui.hyperlink_to(
                            "https://github.com/nntu/HIKView",
                            "https://github.com/nntu/HIKView",
                        );
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_build_version).color(TEXT_MUTED));
                        ui.label(format!("v{APP_VERSION} (Build #{BUILD_NUMBER})"));
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_license).color(TEXT_MUTED));
                        ui.label("MIT OR Apache-2.0 (libmpv loaded dynamically)");
                        ui.end_row();

                        ui.label(egui::RichText::new(&t.label_tech_stack).color(TEXT_MUTED));
                        ui.label("Rust · eframe/egui (glow) · libmpv · SQLite (WAL) · AES-256-GCM");
                        ui.end_row();
                    });
            });
    }

    fn render_lock_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = self.t();
        ui.add_space(32.0);
        egui::Frame::NONE
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(24))
            .show(ui, |ui| {
                ui.set_max_width(480.0);
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_tex {
                        ui.image(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(40.0, 40.0),
                        ));
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&t.lock_title)
                                .size(18.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            egui::RichText::new(&t.lock_subtitle)
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    });
                });

                ui.add_space(14.0);
                ui.label(&t.label_master_pw);
                let pw_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.unlock_password_input)
                        .password(true)
                        .desired_width(300.0),
                );
                let enter_pressed =
                    pw_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if let Some(err) = &self.unlock_error {
                    ui.add_space(4.0);
                    ui.colored_label(STATUS_ERR, err);
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, &t.btn_unlock).clicked() || enter_pressed {
                        let pw = SecretString::from(self.unlock_password_input.clone());
                        match self.controller.unlock_with_master_password(pw) {
                            Ok(()) => {
                                self.unlock_password_input.clear();
                                self.unlock_error = None;
                                self.confirm_forgot_master = false;
                                self.controller.sync_all_devices_background(ctx);
                            }
                            Err(e) => {
                                self.unlock_error = Some(e);
                            }
                        }
                    }

                    if ui.button(&t.btn_forgot_master_pw).clicked() {
                        self.confirm_forgot_master = !self.confirm_forgot_master;
                    }
                });

                if self.confirm_forgot_master {
                    ui.add_space(12.0);
                    egui::Frame::NONE
                        .fill(BG_CANVAS)
                        .stroke(Stroke::new(1.0, STATUS_WARN))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.colored_label(STATUS_WARN, &t.forgot_title);
                            ui.label(&t.forgot_desc_1);
                            ui.label(&t.forgot_desc_2);
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if primary_button(ui, &t.btn_reset_master_key).clicked() {
                                    self.controller.explicit_reset_credentials(ctx);
                                    self.unlock_password_input.clear();
                                    self.unlock_error = None;
                                    self.confirm_forgot_master = false;
                                }
                                if ui.button(&t.btn_cancel).clicked() {
                                    self.confirm_forgot_master = false;
                                }
                            });
                        });
                }
            });
    }
}
