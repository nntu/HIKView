//! Application state, async command dispatch, and offline-first startup orchestration.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use chrono::{Local, NaiveDate};
use eframe::egui;
use secrecy::SecretString;
use tokio::runtime::Runtime;
use uuid::Uuid;

use crate::core::export::{
    CONFIG_EXPORT_FORMAT_VERSION, ConfigExport, ExportedCamera, ExportedDevice, ExportedSlot,
    ExportedView,
};
use crate::core::{
    AppSettings, Camera, Device, DeviceReachability, DeviceUpsert, HttpScheme, View,
};
use crate::devices::{DeviceManager, DeviceTreeGroup};
use crate::playback::timeline::LocalDayWindow;
use crate::providers::isapi::{
    IsapiClient, IsapiEndpoint, IsapiScheme, RecordingSearchRequest, RecordingSegment,
};
use crate::providers::manual::ManualChannelSpec;
use crate::security::crypto::{
    DataEncryptionKey, unwrap_dek_with_password, wrap_dek_with_password,
};
use crate::security::key_manager::{
    KeyManagerError, load_or_create_automatic_key, remove_key_file_if_exists,
    reset_automatic_key_explicit, save_automatic_key_from_dek,
};
use crate::storage::repositories::CryptoMode;
use crate::storage::{DbWorker, backup_database, open_and_migrate, open_read_only, repositories};
use crate::views::{ViewDraft, ViewManager};

pub enum AppEvent {
    TreeLoaded(Vec<DeviceTreeGroup>),
    ViewsLoaded {
        views: Vec<View>,
        settings: AppSettings,
        select_view_id: Option<Uuid>,
    },
    ViewSaveFailed(String),
    ConnectionTested {
        device_id: Option<Uuid>,
        reachability: DeviceReachability,
        message: String,
    },
    DiscoveryFinished {
        device_id: Uuid,
        message: String,
    },
    DeletePreview {
        device_id: Uuid,
        device_name: String,
        affected_views: Vec<(Uuid, String)>,
    },
    PlaybackSearchFinished {
        camera_id: Uuid,
        generation: u64,
        window: LocalDayWindow,
        result: Result<Vec<RecordingSegment>, String>,
    },
    StatusMessage(String),
    ErrorMessage(String),
}

#[derive(Debug, Clone)]
pub struct PendingDelete {
    pub device_id: Uuid,
    pub device_name: String,
    pub affected_views: Vec<(Uuid, String)>,
}

#[derive(Debug, Clone)]
pub struct PlaybackSearchOutcome {
    pub camera_id: Uuid,
    pub generation: u64,
    pub window: LocalDayWindow,
    pub result: Result<Vec<RecordingSegment>, String>,
}

pub struct AppController {
    runtime: Runtime,
    db: Arc<DbWorker>,
    dek: Option<DataEncryptionKey>,
    manager: Option<Arc<DeviceManager>>,
    view_manager: Arc<ViewManager>,
    key_path: PathBuf,
    pub crypto_mode: CryptoMode,
    pub is_locked: bool,
    pub key_error: Option<String>,
    pub tree: Vec<DeviceTreeGroup>,
    pub devices_by_id: Arc<HashMap<Uuid, Device>>,
    pub cameras_by_id: Arc<HashMap<Uuid, Camera>>,
    pub views: Vec<View>,
    pub settings: AppSettings,
    pub active_view_id: Option<Uuid>,
    pub live_dirty: bool,
    pub reachability: HashMap<Uuid, DeviceReachability>,
    pub status_line: String,
    pub last_error: Option<String>,
    pub pending_delete: Option<PendingDelete>,
    pub latest_playback_search: Option<PlaybackSearchOutcome>,
    pub telemetry_cfg: crate::core::config_ini::TelemetryIniConfig,
    event_tx: Sender<AppEvent>,
    event_rx: Receiver<AppEvent>,
}

impl AppController {
    pub fn bootstrap() -> Result<Self, String> {
        let data_dir = resolve_data_dir();
        let db_path = data_dir.join("hikview.db");
        let key_path = data_dir.join("master.key");

        let db_cfg = crate::core::config_ini::load_database_ini(&data_dir);
        let (conn, is_read_only) = if db_cfg.read_only {
            let c = open_read_only(&db_path)
                .map_err(|e| format!("Database read-only init failed: {e}"))?;
            (c, true)
        } else {
            let c = open_and_migrate(&db_path).map_err(|e| format!("Database init failed: {e}"))?;
            (c, false)
        };
        let has_creds = repositories::has_any_encrypted_credentials(&conn)
            .map_err(|e| format!("Database check failed: {e}"))?;
        let crypto_meta = repositories::get_crypto_metadata(&conn)
            .map_err(|e| format!("Crypto metadata check failed: {e}"))?;

        let db = Arc::new(
            DbWorker::start_with_pool(conn, &db_path, db_cfg.read_pool_size, is_read_only)
                .map_err(|e| format!("Database reader pool init failed: {e}"))?,
        );
        let view_manager = Arc::new(ViewManager::new(db.clone()));
        let runtime = Runtime::new().map_err(|e| format!("Failed to start tokio runtime: {e}"))?;

        let (event_tx, event_rx) = mpsc::channel();

        let (crypto_mode, is_locked, dek_opt, manager, key_error, status_line) = if crypto_meta
            .as_ref()
            .is_some_and(|m| m.mode == CryptoMode::Secure)
        {
            (
                CryptoMode::Secure,
                true,
                None,
                None,
                None,
                "Locked (Secure Mode — enter Master Password)".to_string(),
            )
        } else {
            match load_or_create_automatic_key(&key_path, has_creds) {
                Ok(dek) => {
                    if !db.is_read_only() {
                        let dek_clone = dek.clone();
                        let _ = db.execute_blocking(move |c| {
                            repositories::upsert_crypto_metadata_automatic(c, &dek_clone)
                        });
                    }
                    let mgr = Arc::new(DeviceManager::new(db.clone(), dek.clone()));
                    let mode_suffix = if db.is_read_only() {
                        " [Read-Only Shared]"
                    } else {
                        ""
                    };
                    (
                        CryptoMode::Automatic,
                        false,
                        Some(dek),
                        Some(mgr),
                        None,
                        format!("Ready (DB: {}{})", db_path.display(), mode_suffix),
                    )
                }
                Err(KeyManagerError::KeyMissing(p)) => (
                    CryptoMode::Automatic,
                    false,
                    None,
                    None,
                    Some(format!(
                        "master.key is missing at {}. Existing encrypted NVR passwords cannot be unlocked.",
                        p.display()
                    )),
                    "Key recovery required (offline metadata readable)".to_string(),
                ),
                Err(KeyManagerError::KeyCorrupt(p, reason)) => (
                    CryptoMode::Automatic,
                    false,
                    None,
                    None,
                    Some(format!(
                        "master.key is corrupt at {} ({reason}). Existing encrypted NVR passwords cannot be unlocked.",
                        p.display()
                    )),
                    "Key recovery required (offline metadata readable)".to_string(),
                ),
                Err(err) => return Err(format!("Key manager error: {err}")),
            }
        };

        let telemetry_cfg = crate::core::config_ini::load_telemetry_ini(&data_dir);

        let mut controller = Self {
            runtime,
            db,
            dek: dek_opt,
            manager,
            view_manager,
            key_path,
            crypto_mode,
            is_locked,
            key_error,
            tree: Vec::new(),
            devices_by_id: Arc::new(HashMap::new()),
            cameras_by_id: Arc::new(HashMap::new()),
            views: Vec::new(),
            settings: AppSettings::default(),
            active_view_id: None,
            live_dirty: false,
            reachability: HashMap::new(),
            status_line,
            last_error: None,
            pending_delete: None,
            latest_playback_search: None,
            telemetry_cfg: telemetry_cfg.clone(),
            event_tx,
            event_rx,
        };

        controller.load_initial_offline_state();
        let _ = controller.rollup_and_purge_telemetry_now(telemetry_cfg.retention_days);
        Ok(controller)
    }

    fn load_initial_offline_state(&mut self) {
        let res = self.db.read_blocking(|conn| {
            let devs = repositories::list_devices(conn)?;
            let cams = repositories::list_all_cameras(conn)?;
            let views = repositories::list_views(conn)?;
            let settings = repositories::get_app_settings(conn)?;
            Ok((devs, cams, views, settings))
        });

        if let Ok((devices, cameras, views, settings)) = res {
            let mut by_dev: HashMap<Uuid, Vec<_>> = HashMap::new();
            for cam in cameras {
                by_dev.entry(cam.device_id).or_default().push(cam);
            }
            self.tree = devices
                .into_iter()
                .map(|device| DeviceTreeGroup {
                    cameras: by_dev.remove(&device.id).unwrap_or_default(),
                    reachability: DeviceReachability::Unknown,
                    device,
                })
                .collect();

            // Restore startup_view_id if valid; otherwise auto-load the first saved view if any.
            self.active_view_id = settings
                .startup_view_id
                .filter(|id| views.iter().any(|v| v.id == *id))
                .or_else(|| views.first().map(|v| v.id));
            self.views = views;
            self.settings = settings;
            if let Some(ini_lang) =
                crate::core::config_ini::load_ui_language_ini(&resolve_data_dir())
            {
                self.settings.ui_language = ini_lang;
            }
            self.live_dirty = self.active_view_id.is_some();
            self.rebuild_lookup_caches();
        }
    }

    fn rebuild_lookup_caches(&mut self) {
        let mut devs = HashMap::with_capacity(self.tree.len());
        let mut cams = HashMap::new();
        for group in &self.tree {
            devs.insert(group.device.id, group.device.clone());
            for cam in &group.cameras {
                cams.insert(cam.id, cam.clone());
            }
        }
        self.devices_by_id = Arc::new(devs);
        self.cameras_by_id = Arc::new(cams);
    }

    pub fn active_view(&self) -> Option<&View> {
        let id = self.active_view_id?;
        self.views.iter().find(|v| v.id == id)
    }

    pub fn devices_and_cameras_maps(&self) -> (HashMap<Uuid, Device>, HashMap<Uuid, Camera>) {
        let mut devs = HashMap::new();
        let mut cams = HashMap::new();
        for group in &self.tree {
            devs.insert(group.device.id, group.device.clone());
            for cam in &group.cameras {
                cams.insert(cam.id, cam.clone());
            }
        }
        (devs, cams)
    }

    pub fn decrypt_password_for_device(&self, device_id: Uuid) -> Option<SecretString> {
        let dek = self.dek.clone()?;
        self.db
            .read_blocking(move |conn| repositories::get_device_password(conn, device_id, &dek))
            .ok()
    }

    pub fn search_playback_day(
        &self,
        device: Device,
        camera: Camera,
        date: NaiveDate,
        generation: u64,
        ctx: &egui::Context,
    ) {
        let Some(window) = LocalDayWindow::from_date_and_tz(date, &Local) else {
            let _ = self.event_tx.send(AppEvent::ErrorMessage(
                "Invalid local calendar date".to_string(),
            ));
            return;
        };
        let Some(password) = self.decrypt_password_for_device(device.id) else {
            let _ = self.event_tx.send(AppEvent::PlaybackSearchFinished {
                camera_id: camera.id,
                generation,
                window,
                result: Err("Missing device credentials".to_string()),
            });
            return;
        };

        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        let track_id = camera
            .main_stream_id
            .clone()
            .unwrap_or_else(|| format!("{}01", camera.channel_id));

        self.runtime.spawn(async move {
            let scheme = match device.http_scheme {
                HttpScheme::Http => IsapiScheme::Http,
                HttpScheme::Https => IsapiScheme::Https,
            };
            let result = async {
                let endpoint = IsapiEndpoint::new(scheme, &device.host, device.http_port)
                    .map_err(|e| e.to_string())?;
                let client = IsapiClient::new(endpoint, &device.username, password)
                    .map_err(|e| e.to_string())?;
                let res = client
                    .search_recordings(&RecordingSearchRequest {
                        track_id,
                        start_utc: window.start_utc,
                        end_utc: window.end_utc,
                        page_size: 50,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>(res.segments)
            }
            .await;

            let _ = tx.send(AppEvent::PlaybackSearchFinished {
                camera_id: camera.id,
                generation,
                window,
                result,
            });
            ctx.request_repaint();
        });
    }

    /// Decrypts passwords only for devices currently referenced by the active View.
    pub fn decrypt_passwords_for_view(
        &self,
        view: &View,
        cameras: &HashMap<Uuid, Camera>,
    ) -> HashMap<Uuid, SecretString> {
        let Some(dek) = self.dek.clone() else {
            return HashMap::new();
        };
        let mut dev_ids: Vec<Uuid> = view
            .slots
            .iter()
            .filter_map(|s| s.camera_id)
            .filter_map(|cid| cameras.get(&cid))
            .map(|c| c.device_id)
            .collect();
        dev_ids.sort_unstable();
        dev_ids.dedup();

        if dev_ids.is_empty() {
            return HashMap::new();
        }

        self.db
            .execute_blocking(move |conn| {
                let mut out = HashMap::new();
                for dev_id in dev_ids {
                    if let Ok(pw) = repositories::get_device_password(conn, dev_id, &dek) {
                        out.insert(dev_id, pw);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default()
    }

    pub fn poll_events(&mut self) {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                AppEvent::TreeLoaded(tree) => {
                    self.tree = tree;
                    self.rebuild_lookup_caches();
                    self.live_dirty = true;
                }
                AppEvent::ViewsLoaded {
                    views,
                    settings,
                    select_view_id,
                } => {
                    self.views = views;
                    self.settings = settings;
                    if let Some(id) = select_view_id {
                        self.active_view_id = Some(id);
                    } else if let Some(current) = self.active_view_id
                        && !self.views.iter().any(|v| v.id == current)
                    {
                        self.active_view_id = None;
                    }
                    self.live_dirty = true;
                }
                AppEvent::ViewSaveFailed(err) => {
                    self.last_error = Some(err);
                }
                AppEvent::ConnectionTested {
                    device_id,
                    reachability,
                    message,
                } => {
                    if let Some(id) = device_id {
                        self.reachability.insert(id, reachability);
                        if let Some(group) = self.tree.iter_mut().find(|g| g.device.id == id) {
                            group.reachability = reachability;
                        }
                    }
                    self.status_line = message;
                    self.last_error = None;
                }
                AppEvent::DiscoveryFinished { device_id, message } => {
                    self.reachability
                        .insert(device_id, DeviceReachability::Reachable);
                    self.status_line = message;
                    self.last_error = None;
                }
                AppEvent::DeletePreview {
                    device_id,
                    device_name,
                    affected_views,
                } => {
                    self.pending_delete = Some(PendingDelete {
                        device_id,
                        device_name,
                        affected_views,
                    });
                }
                AppEvent::PlaybackSearchFinished {
                    camera_id,
                    generation,
                    window,
                    result,
                } => {
                    self.latest_playback_search = Some(PlaybackSearchOutcome {
                        camera_id,
                        generation,
                        window,
                        result,
                    });
                }
                AppEvent::StatusMessage(msg) => {
                    self.status_line = msg;
                    self.last_error = None;
                }
                AppEvent::ErrorMessage(err) => {
                    self.last_error = Some(err);
                }
            }
        }
    }

    pub fn set_camera_alias(&self, camera_id: Uuid, alias: Option<String>, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.set_camera_alias(camera_id, alias).await {
                Ok(()) => {
                    let _ = tx.send(AppEvent::StatusMessage("Updated camera alias".to_string()));
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Alias update failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn rename_camera(
        &self,
        camera_id: Uuid,
        new_name: String,
        sync_nvr: bool,
        sync_osd: bool,
        ctx: &egui::Context,
    ) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr
                .rename_camera(camera_id, &new_name, sync_nvr, sync_osd)
                .await
            {
                Ok(outcome) => {
                    let msg = if let Some(report) = outcome.isapi_report {
                        if report.warnings.is_empty() {
                            format!("Renamed camera to '{}'", new_name.trim())
                        } else {
                            format!(
                                "Renamed camera to '{}' (warnings: {})",
                                new_name.trim(),
                                report.warnings.join("; ")
                            )
                        }
                    } else {
                        "Updated camera alias".to_string()
                    };
                    let _ = tx.send(AppEvent::StatusMessage(msg));
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Camera rename failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn save_app_settings(&mut self, settings: AppSettings, ctx: &egui::Context) {
        let vm = self.view_manager.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.settings = settings.clone();
        self.live_dirty = true;
        self.runtime.spawn(async move {
            let _ = vm.save_settings(settings.clone()).await;
            if let Ok(views) = vm.list_views().await {
                let _ = tx.send(AppEvent::ViewsLoaded {
                    views,
                    settings,
                    select_view_id: None,
                });
            }
            ctx.request_repaint();
        });
    }

    pub fn set_ui_language(&mut self, lang: String, ctx: &egui::Context) {
        let normalized = lang.trim().to_ascii_lowercase();
        if normalized.is_empty() || self.settings.ui_language == normalized {
            return;
        }
        self.settings.ui_language = normalized.clone();
        if let Err(err) =
            crate::core::config_ini::save_ui_language_ini(&resolve_data_dir(), &normalized)
        {
            tracing::warn!(error = %err, "Failed to persist ui language to config.ini");
        }
        let settings = self.settings.clone();
        let vm = self.view_manager.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            let _ = vm.save_settings(settings).await;
            ctx.request_repaint();
        });
    }

    pub fn record_telemetry_sample(
        &self,
        metrics: &[crate::live::manager::StreamDebugMetric],
        interval_secs: u64,
    ) {
        if metrics.is_empty() {
            return;
        }
        let sampled_at = chrono::Utc::now().to_rfc3339();
        let total_bitrate_kbps: i64 = metrics.iter().map(|m| m.bitrate_kbps).sum();
        let total_mbps = total_bitrate_kbps as f64 / 1000.0;
        let est_mb_per_s = total_bitrate_kbps as f64 / 8000.0;
        let active_streams = metrics.len();

        let mut cam_samples = Vec::with_capacity(metrics.len());
        for m in metrics {
            let cam_id = self
                .cameras_by_id
                .values()
                .find(|c| c.device_id == m.device_id && c.channel_id == m.channel_id)
                .map(|c| c.id);
            let q = match m.quality {
                crate::core::ResolvedQuality::Main => "main",
                crate::core::ResolvedQuality::Sub => "sub",
            };
            cam_samples.push(repositories::CameraTelemetrySampleInput {
                device_id: m.device_id,
                camera_id: cam_id,
                channel_id: m.channel_id.clone(),
                quality: q.to_string(),
                codec: m.codec.clone(),
                resolution: m.resolution.clone(),
                hwdec: m.hwdec.clone(),
                bitrate_kbps: m.bitrate_kbps,
                fps: m.fps,
                state: m.state.clone(),
            });
        }

        if self.db.is_read_only() {
            return;
        }
        let db = Arc::clone(&self.db);
        let interval = interval_secs.max(1) as i64;
        self.runtime.spawn(async move {
            let _ = db
                .execute(move |conn| {
                    repositories::insert_telemetry_batch(
                        conn,
                        &sampled_at,
                        interval,
                        active_streams,
                        total_bitrate_kbps,
                        total_mbps,
                        est_mb_per_s,
                        &cam_samples,
                    )
                })
                .await;
        });
    }

    pub fn rollup_and_purge_telemetry_now(
        &self,
        retention_days: u64,
    ) -> Result<(usize, usize), String> {
        if self.db.is_read_only() {
            return Ok((0, 0));
        }
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(retention_days as i64)).to_rfc3339();
        self.db
            .execute_blocking(move |conn| {
                repositories::rollup_and_purge_telemetry_before(conn, &cutoff)
            })
            .map_err(|e| e.to_string())
    }

    pub fn rollup_and_purge_telemetry_async(&self, retention_days: u64) {
        if self.db.is_read_only() {
            return;
        }
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(retention_days as i64)).to_rfc3339();
        let db = Arc::clone(&self.db);
        self.runtime.spawn(async move {
            let _ = db
                .execute(move |conn| repositories::rollup_and_purge_telemetry_before(conn, &cutoff))
                .await;
        });
    }

    pub fn load_telemetry_evaluation(
        &self,
        hours: i64,
    ) -> Result<repositories::TelemetryEvaluationReport, String> {
        let since = (chrono::Utc::now() - chrono::Duration::hours(hours.max(1))).to_rfc3339();
        self.db
            .read_blocking(move |conn| {
                let (system, cameras) = repositories::query_telemetry_evaluation(conn, &since)?;
                let nvrs = repositories::summarize_nvr_evaluations(&cameras);
                Ok(repositories::TelemetryEvaluationReport {
                    system,
                    nvrs,
                    cameras,
                })
            })
            .map_err(|e| e.to_string())
    }

    pub fn backup_database_now(&mut self) {
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let dest = resolve_data_dir()
            .join("backups")
            .join(format!("hikview-{stamp}.db"));
        let dest_clone = dest.clone();
        match self
            .db
            .read_blocking(move |conn| backup_database(conn, &dest_clone))
        {
            Ok(()) => {
                self.status_line = format!("Backup saved: {}", dest.display());
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(format!("Backup failed: {e}"));
            }
        }
    }

    pub fn export_config_json_now(&mut self) {
        let export = ConfigExport {
            format_version: CONFIG_EXPORT_FORMAT_VERSION,
            exported_at: chrono::Utc::now().to_rfc3339(),
            note: Some(
                "Secrets (passwords, keys, credential-bearing URLs) are intentionally excluded."
                    .to_string(),
            ),
            devices: self
                .tree
                .iter()
                .map(|g| ExportedDevice {
                    id: g.device.id,
                    name: g.device.name.clone(),
                    host: g.device.host.clone(),
                    http_scheme: g.device.http_scheme,
                    http_port: g.device.http_port,
                    rtsp_port: g.device.rtsp_port,
                    username: g.device.username.clone(),
                    enabled: g.device.enabled,
                    cameras: g
                        .cameras
                        .iter()
                        .map(|c| ExportedCamera {
                            id: c.id,
                            channel_id: c.channel_id.clone(),
                            name: c.name.clone(),
                            main_stream_id: c.main_stream_id.clone(),
                            sub_stream_id: c.sub_stream_id.clone(),
                            source: c.source,
                        })
                        .collect(),
                })
                .collect(),
            views: self
                .views
                .iter()
                .map(|v| ExportedView {
                    id: v.id,
                    name: v.name.clone(),
                    layout: v.layout.count(),
                    slots: v
                        .slots
                        .iter()
                        .map(|s| ExportedSlot {
                            position: s.position,
                            camera_id: s.camera_id,
                            quality: s.quality,
                        })
                        .collect(),
                })
                .collect(),
        };

        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let dir = resolve_data_dir().join("exports");
        let dest = dir.join(format!("hikview-config-{stamp}.json"));
        match export.to_json_pretty() {
            Ok(json) => {
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    self.last_error = Some(format!("Create export dir failed: {e}"));
                    return;
                }
                match std::fs::write(&dest, json) {
                    Ok(()) => {
                        self.status_line =
                            format!("Config exported (no secrets): {}", dest.display());
                        self.last_error = None;
                    }
                    Err(e) => self.last_error = Some(format!("Write export failed: {e}")),
                }
            }
            Err(e) => self.last_error = Some(format!("Serialize config failed: {e}")),
        }
    }

    pub fn refresh_tree(&self, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match mgr.load_offline_tree(&reach).await {
                Ok(tree) => {
                    let _ = tx.send(AppEvent::TreeLoaded(tree));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(e.to_string()));
                }
            }
            ctx.request_repaint();
        });
    }

    /// Silently syncs camera names & availability from all enabled NVRs in the background
    /// after startup or unlock so multiple HikView machines stay consistent with the NVR.
    pub fn sync_all_devices_background(&self, ctx: &egui::Context) {
        if self.is_locked {
            return;
        }
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let device_ids: Vec<Uuid> = self
            .tree
            .iter()
            .filter(|g| g.device.enabled)
            .map(|g| g.device.id)
            .collect();
        if device_ids.is_empty() {
            return;
        }

        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            let mut any_updated = false;
            for device_id in device_ids {
                match mgr.sync_device_background(device_id).await {
                    Ok(_report) => {
                        let _ = tx.send(AppEvent::ConnectionTested {
                            device_id: Some(device_id),
                            reachability: DeviceReachability::Reachable,
                            message: String::new(),
                        });
                        any_updated = true;
                    }
                    Err(err) => {
                        tracing::debug!(%device_id, error = %err, "background NVR sync skipped");
                    }
                }
            }
            if any_updated {
                if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                    let _ = tx.send(AppEvent::TreeLoaded(tree));
                }
                ctx.request_repaint();
            }
        });
    }

    pub fn assign_live_slot_camera(&mut self, view_id: Uuid, pos: u8, camera_id: Uuid) -> bool {
        let Some(view) = self.views.iter_mut().find(|v| v.id == view_id) else {
            return false;
        };
        if pos >= view.layout.count() {
            return false;
        }
        if let Some(slot) = view.slots.iter_mut().find(|s| s.position == pos) {
            slot.camera_id = Some(camera_id);
        } else {
            view.slots.push(crate::core::ViewSlot {
                position: pos,
                camera_id: Some(camera_id),
                quality: crate::core::StreamQuality::Auto,
            });
            view.slots.sort_by_key(|s| s.position);
        }
        self.live_dirty = true;
        true
    }

    pub fn swap_live_slots(&mut self, view_id: Uuid, a: u8, b: u8) -> bool {
        if a == b {
            return false;
        }
        let Some(view) = self.views.iter_mut().find(|v| v.id == view_id) else {
            return false;
        };
        if a >= view.layout.count() || b >= view.layout.count() {
            return false;
        }
        let mut draft = ViewDraft::from_saved(view);
        if draft.swap_slots(a, b).is_err() {
            return false;
        }
        view.slots = draft.slots.into_values().collect();
        self.live_dirty = true;
        true
    }

    pub fn save_view_draft_blocking(&mut self, draft: &ViewDraft) -> Result<(), String> {
        let saved = self
            .runtime
            .block_on(self.view_manager.save_draft(draft))
            .map_err(|e| e.to_string())?;
        if let Ok(views) = self.runtime.block_on(self.view_manager.list_views()) {
            self.views = views;
        }
        self.status_line = format!("Saved View '{}'", saved.name);
        Ok(())
    }

    pub fn reload_views_blocking(&mut self) {
        if let Ok(views) = self.runtime.block_on(self.view_manager.list_views()) {
            self.views = views;
        }
        self.live_dirty = true;
    }

    pub fn save_view_draft(&self, draft: ViewDraft, ctx: &egui::Context) {
        let vm = self.view_manager.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match vm.save_draft(&draft).await {
                Ok(saved) => {
                    let _ = tx.send(AppEvent::StatusMessage(format!(
                        "Saved View '{}'",
                        saved.name
                    )));
                    if let (Ok(views), Ok(settings)) =
                        (vm.list_views().await, vm.get_settings().await)
                    {
                        let _ = tx.send(AppEvent::ViewsLoaded {
                            views,
                            settings,
                            select_view_id: Some(saved.id),
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ViewSaveFailed(format!("Save View failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn duplicate_view(&self, source_id: Uuid, new_name: String, ctx: &egui::Context) {
        let vm = self.view_manager.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match vm.duplicate_view(source_id, new_name).await {
                Ok(dup) => {
                    let _ = tx.send(AppEvent::StatusMessage(format!(
                        "Duplicated View '{}'",
                        dup.name
                    )));
                    if let (Ok(views), Ok(settings)) =
                        (vm.list_views().await, vm.get_settings().await)
                    {
                        let _ = tx.send(AppEvent::ViewsLoaded {
                            views,
                            settings,
                            select_view_id: Some(dup.id),
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!(
                        "Duplicate View failed: {e}"
                    )));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn delete_view(&self, view_id: Uuid, ctx: &egui::Context) {
        let vm = self.view_manager.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match vm.delete_view(view_id).await {
                Ok(_) => {
                    let _ = tx.send(AppEvent::StatusMessage("View deleted".to_string()));
                    if let (Ok(views), Ok(settings)) =
                        (vm.list_views().await, vm.get_settings().await)
                    {
                        let _ = tx.send(AppEvent::ViewsLoaded {
                            views,
                            settings,
                            select_view_id: None,
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Delete View failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn set_startup_view(&self, view_id: Option<Uuid>, ctx: &egui::Context) {
        let vm = self.view_manager.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match vm.set_startup_view(view_id).await {
                Ok(settings) => {
                    let _ = tx.send(AppEvent::StatusMessage("Updated startup View".to_string()));
                    if let Ok(views) = vm.list_views().await {
                        let _ = tx.send(AppEvent::ViewsLoaded {
                            views,
                            settings,
                            select_view_id: None,
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!(
                        "Set startup View failed: {e}"
                    )));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn save_device(&self, input: DeviceUpsert, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            let _ = self.event_tx.send(AppEvent::ErrorMessage(
                "Key recovery required before saving credentials".to_string(),
            ));
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();

        self.runtime.spawn(async move {
            match mgr.save_device(input).await {
                Ok(dev) => {
                    let _ = tx.send(AppEvent::StatusMessage(format!("Saved NVR '{}'", dev.name)));
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Save NVR failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn test_unsaved(
        &self,
        scheme: HttpScheme,
        host: String,
        port: u16,
        username: String,
        password: SecretString,
        ctx: &egui::Context,
    ) {
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match DeviceManager::test_unsaved_connection(scheme, &host, port, &username, password)
                .await
            {
                Ok(info) => {
                    let model = info.model.unwrap_or_else(|| "Unknown model".to_string());
                    let _ = tx.send(AppEvent::ConnectionTested {
                        device_id: None,
                        reachability: DeviceReachability::Reachable,
                        message: format!("Connection OK ({model})"),
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!(
                        "Connection test failed: {e}"
                    )));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn test_device(&self, device_id: Uuid, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.test_device_connection(device_id).await {
                Ok(info) => {
                    let model = info.model.unwrap_or_else(|| "Unknown model".to_string());
                    let _ = tx.send(AppEvent::ConnectionTested {
                        device_id: Some(device_id),
                        reachability: DeviceReachability::Reachable,
                        message: format!("NVR reachable ({model})"),
                    });
                }
                Err(e) => {
                    let reach = match &e {
                        crate::devices::DeviceError::Provider(
                            crate::providers::isapi::ProviderError::Auth,
                        ) => DeviceReachability::AuthError,
                        _ => DeviceReachability::Offline,
                    };
                    let _ = tx.send(AppEvent::ConnectionTested {
                        device_id: Some(device_id),
                        reachability: reach,
                        message: format!("Connection check failed: {e}"),
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn discover_device(&self, device_id: Uuid, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.discover_device(device_id).await {
                Ok(report) => {
                    if !report.warnings.is_empty() {
                        tracing::warn!(%device_id, warnings = ?report.warnings, "ISAPI discovery completed with warnings");
                    }
                    let count = report.cameras.len();
                    let _ = tx.send(AppEvent::DiscoveryFinished {
                        device_id,
                        message: format!(
                            "Discovered {count} camera(s) (complete={})",
                            report.complete
                        ),
                    });
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                }
                Err(e) => {
                    tracing::error!(%device_id, error = %e, "ISAPI discovery failed");
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Discovery failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn add_manual_camera(&self, device_id: Uuid, spec: ManualChannelSpec, ctx: &egui::Context) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.add_manual_camera(device_id, spec).await {
                Ok(cam) => {
                    let _ = tx.send(AppEvent::StatusMessage(format!(
                        "Added manual channel {} ('{}')",
                        cam.channel_id, cam.name
                    )));
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!(
                        "Add manual camera failed: {e}"
                    )));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn request_delete_preview(
        &self,
        device_id: Uuid,
        device_name: String,
        ctx: &egui::Context,
    ) {
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.affected_views(device_id).await {
                Ok(affected_views) => {
                    let _ = tx.send(AppEvent::DeletePreview {
                        device_id,
                        device_name,
                        affected_views,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!(
                        "Delete preview failed: {e}"
                    )));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn confirm_delete_device(&mut self, device_id: Uuid, ctx: &egui::Context) {
        self.pending_delete = None;
        let Some(mgr) = self.manager.clone() else {
            return;
        };
        let vm = self.view_manager.clone();
        let reach = self.reachability.clone();
        let tx = self.event_tx.clone();
        let ctx = ctx.clone();
        self.runtime.spawn(async move {
            match mgr.delete_device(device_id).await {
                Ok(_) => {
                    let _ = tx.send(AppEvent::StatusMessage("NVR deleted".to_string()));
                    if let Ok(tree) = mgr.load_offline_tree(&reach).await {
                        let _ = tx.send(AppEvent::TreeLoaded(tree));
                    }
                    if let (Ok(views), Ok(settings)) =
                        (vm.list_views().await, vm.get_settings().await)
                    {
                        let _ = tx.send(AppEvent::ViewsLoaded {
                            views,
                            settings,
                            select_view_id: None,
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::ErrorMessage(format!("Delete failed: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn explicit_reset_credentials(&mut self, ctx: &egui::Context) {
        match reset_automatic_key_explicit(&self.key_path) {
            Ok(dek) => {
                let dek_clone = dek.clone();
                if let Err(e) = self.db.execute_blocking(move |conn| {
                    repositories::clear_all_device_credentials(conn)?;
                    repositories::upsert_crypto_metadata_automatic(conn, &dek_clone)
                }) {
                    self.last_error = Some(format!("Failed to reset DB credentials: {e}"));
                    return;
                }
                self.dek = Some(dek.clone());
                self.manager = Some(Arc::new(DeviceManager::new(self.db.clone(), dek)));
                self.crypto_mode = CryptoMode::Automatic;
                self.is_locked = false;
                self.key_error = None;
                self.live_dirty = true;
                self.status_line =
                    "Reset credentials to Automatic Mode; please re-enter NVR passwords."
                        .to_string();
                self.refresh_tree(ctx);
            }
            Err(e) => {
                self.last_error = Some(format!("Failed to reset master.key: {e}"));
            }
        }
    }

    pub fn unlock_with_master_password(&mut self, password: SecretString) -> Result<(), String> {
        let meta = self
            .db
            .read_blocking(repositories::get_crypto_metadata)
            .map_err(|e| format!("Database error: {e}"))?
            .ok_or_else(|| "Missing crypto metadata".to_string())?;

        let (Some(wrapped), Some(nonce), Some(salt), Some(params_json)) = (
            meta.wrapped_dek,
            meta.wrapping_nonce,
            meta.kdf_salt,
            meta.kdf_params,
        ) else {
            return Err("Incomplete Secure Mode metadata in database".to_string());
        };

        let dek = unwrap_dek_with_password(
            &meta.active_key_id,
            &wrapped,
            &nonce,
            &salt,
            &params_json,
            &password,
        )
        .map_err(|_| "Incorrect Master Password".to_string())?;

        self.dek = Some(dek.clone());
        self.manager = Some(Arc::new(DeviceManager::new(self.db.clone(), dek)));
        self.is_locked = false;
        self.live_dirty = true;
        self.last_error = None;
        self.status_line = "Unlocked (Secure Mode)".to_string();
        tracing::info!("HikView unlocked via Master Password");
        Ok(())
    }

    pub fn enable_secure_mode(&mut self, new_password: SecretString) -> Result<(), String> {
        use secrecy::ExposeSecret;
        if new_password.expose_secret().len() < 4 {
            return Err("Master Password must be at least 4 characters".to_string());
        }
        let dek = self
            .dek
            .clone()
            .ok_or_else(|| "Unlock or recover credentials first".to_string())?;

        let wrapped = wrap_dek_with_password(&dek, &new_password)
            .map_err(|e| format!("Failed to wrap key: {e}"))?;
        let key_id = dek.key_id().to_string();

        self.db
            .execute_blocking(move |conn| {
                repositories::upsert_crypto_metadata_secure(conn, &key_id, &wrapped)
            })
            .map_err(|e| format!("Failed to save Secure Mode metadata: {e}"))?;

        remove_key_file_if_exists(&self.key_path)
            .map_err(|e| format!("Failed to remove master.key: {e}"))?;

        self.crypto_mode = CryptoMode::Secure;
        self.status_line = "Secure Mode enabled (Master Password active)".to_string();
        self.last_error = None;
        tracing::info!("switched to Secure Mode (Master Password + Argon2id)");
        Ok(())
    }

    pub fn change_master_password(
        &mut self,
        current_password: SecretString,
        new_password: SecretString,
    ) -> Result<(), String> {
        use secrecy::ExposeSecret;
        if new_password.expose_secret().len() < 4 {
            return Err("New Master Password must be at least 4 characters".to_string());
        }
        let meta = self
            .db
            .read_blocking(repositories::get_crypto_metadata)
            .map_err(|e| format!("Database error: {e}"))?
            .ok_or_else(|| "Missing crypto metadata".to_string())?;
        let (Some(wrapped), Some(nonce), Some(salt), Some(params_json)) = (
            meta.wrapped_dek,
            meta.wrapping_nonce,
            meta.kdf_salt,
            meta.kdf_params,
        ) else {
            return Err("Not in Secure Mode".to_string());
        };

        let dek = unwrap_dek_with_password(
            &meta.active_key_id,
            &wrapped,
            &nonce,
            &salt,
            &params_json,
            &current_password,
        )
        .map_err(|_| "Current Master Password is incorrect".to_string())?;

        let rewrapped = wrap_dek_with_password(&dek, &new_password)
            .map_err(|e| format!("Failed to re-wrap key: {e}"))?;
        let key_id = dek.key_id().to_string();

        self.db
            .execute_blocking(move |conn| {
                repositories::upsert_crypto_metadata_secure(conn, &key_id, &rewrapped)
            })
            .map_err(|e| format!("Failed to update Master Password: {e}"))?;

        self.status_line = "Master Password updated".to_string();
        self.last_error = None;
        tracing::info!("Master Password changed");
        Ok(())
    }

    pub fn disable_secure_mode(&mut self, current_password: SecretString) -> Result<(), String> {
        let meta = self
            .db
            .read_blocking(repositories::get_crypto_metadata)
            .map_err(|e| format!("Database error: {e}"))?
            .ok_or_else(|| "Missing crypto metadata".to_string())?;
        let (Some(wrapped), Some(nonce), Some(salt), Some(params_json)) = (
            meta.wrapped_dek,
            meta.wrapping_nonce,
            meta.kdf_salt,
            meta.kdf_params,
        ) else {
            return Err("Not in Secure Mode".to_string());
        };

        let dek = unwrap_dek_with_password(
            &meta.active_key_id,
            &wrapped,
            &nonce,
            &salt,
            &params_json,
            &current_password,
        )
        .map_err(|_| "Current Master Password is incorrect".to_string())?;

        save_automatic_key_from_dek(&self.key_path, &dek)
            .map_err(|e| format!("Failed to write master.key: {e}"))?;
        let dek_clone = dek.clone();
        self.db
            .execute_blocking(move |conn| {
                repositories::upsert_crypto_metadata_automatic(conn, &dek_clone)
            })
            .map_err(|e| format!("Database update failed: {e}"))?;

        self.crypto_mode = CryptoMode::Automatic;
        self.status_line = "Switched to Automatic Mode (master.key)".to_string();
        self.last_error = None;
        tracing::info!("switched from Secure Mode to Automatic Mode");
        Ok(())
    }
}

pub fn resolve_data_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var("HIKVIEW_DATA_DIR")
        && !explicit.trim().is_empty()
    {
        return PathBuf::from(explicit);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        return exe_dir.join("data");
    }

    PathBuf::from("data")
}
