//! G1 Core UI: Offline-first Device Tree, NVR CRUD, Discovery, Manual Camera, and Key Recovery.

use eframe::egui;
use secrecy::SecretString;
use uuid::Uuid;

use crate::app::AppController;
use crate::core::{Availability, Device, DeviceReachability, DeviceUpsert, HttpScheme};
use crate::providers::manual::ManualChannelSpec;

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
    tree_filter: String,
    selected_device_id: Option<Uuid>,
    nvr_form: Option<NvrFormState>,
    manual_form: Option<ManualCamFormState>,
}

impl HikViewApp {
    pub fn new(controller: AppController) -> Self {
        Self {
            controller,
            tree_filter: String::new(),
            selected_device_id: None,
            nvr_form: None,
            manual_form: None,
        }
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::left("device_tree_panel")
            .resizable(true)
            .default_size(300.0)
            .show(ui, |ui| {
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
                                        "  ch {} | {} [{}]",
                                        cam.channel_id,
                                        cam.display_name(),
                                        avail
                                    );
                                    if ui
                                        .selectable_label(
                                            self.selected_device_id == Some(dev.id),
                                            label,
                                        )
                                        .clicked()
                                    {
                                        self.selected_device_id = Some(dev.id);
                                    }
                                }
                            });
                    }
                });
            });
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
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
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
        self.render_nvr_dialog(&ctx);
        self.render_manual_cam_dialog(&ctx);
        self.render_delete_dialog(&ctx);

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("HikView — G1 Core Device & Camera Registry");
            ui.separator();
            ui.label(format!(
                "Loaded {} NVR(s) from offline SQLite registry.",
                self.controller.tree.len()
            ));
            ui.add_space(8.0);
            ui.label("Live View grid (G2) and Playback timeline (G3) will mount here.");
            ui.small("For G0 RTSP multi-stream testing, run: .\\build.ps1 -RunExample media_poc");
        });
    }
}
