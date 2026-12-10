//! External file-based UI localization (`language/*.json`) with built-in VI/EN fallback.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const BUILTIN_VI_JSON: &str = include_str!("../../language/vi.json");
const BUILTIN_EN_JSON: &str = include_str!("../../language/en.json");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Texts {
    pub language_name: String,
    pub short_label: String,
    #[serde(default)]
    pub font: Option<String>,
    #[serde(default)]
    pub fonts: Vec<String>,

    // Top bar & modes
    pub hide_sidebar_tip: String,
    pub show_sidebar_tip: String,
    pub mode_about: String,
    pub mode_locked: String,
    pub mode_nvr_config: String,
    pub mode_playback: String,
    pub mode_view_editor: String,
    pub mode_live: String,
    pub streams_label: String,
    pub btn_about: String,
    pub tab_main_view: String,
    pub tab_device_mgmt: String,
    pub tab_analytics: String,
    pub col_nvr_name: String,
    pub col_address: String,
    pub col_ports: String,
    pub col_cameras: String,
    pub btn_test_all: String,
    pub total_prefix: String,
    pub btn_settings: String,
    pub btn_backup_db: String,
    pub btn_add_nvr: String,
    pub btn_new_view: String,
    pub default_view_prefix: String,

    // Sidebar - Saved Views & Devices
    pub sec_saved_views: String,
    pub empty_saved_views: String,
    pub btn_del: String,
    pub btn_pin: String,
    pub btn_unpin: String,
    pub btn_dup: String,
    pub btn_edit: String,
    pub copy_suffix: String,
    pub sec_devices_cameras: String,
    pub filter_hint: String,
    pub empty_nvrs: String,
    pub reach_cached: String,
    pub reach_online: String,
    pub reach_auth_err: String,
    pub reach_offline: String,
    pub btn_test: String,
    pub btn_discover: String,
    pub btn_add_cam: String,
    pub btn_alias: String,
    pub btn_play: String,

    // View Editor
    pub new_custom_view: String,
    pub edit_custom_view: String,
    pub label_name: String,
    pub label_grid: String,
    pub btn_cancel: String,
    pub btn_save_view: String,
    pub view_editor_hint: String,
    pub slot_prefix: String,
    pub drop_or_click_cam: String,
    pub missing_camera: String,
    pub quality_auto: String,
    pub quality_main: String,
    pub quality_sub: String,

    // Live Grid & Tiles
    pub welcome_title: String,
    pub welcome_step_1: String,
    pub welcome_step_2: String,
    pub grid_suffix: String,
    pub btn_reload: String,
    pub btn_stop_all: String,
    pub btn_edit_view: String,
    pub btn_full: String,
    pub slot_empty_badge: String,
    pub slot_empty_body: String,
    pub slot_unavailable: String,
    pub slot_budget_cap: String,
    pub slot_budget_body: String,
    pub slot_no_libmpv: String,
    pub slot_connecting: String,
    pub slot_auth_err: String,

    // Dialogs
    pub dlg_shrink_title: String,
    pub btn_confirm_shrink: String,
    pub dlg_unsaved_title: String,
    pub dlg_unsaved_msg: String,
    pub btn_save_and_switch: String,
    pub btn_discard_and_switch: String,
    pub dlg_del_view_title: String,
    pub btn_confirm_delete: String,

    // NVR Config Page
    pub btn_back: String,
    pub add_new_nvr: String,
    pub edit_nvr_prefix: String,
    pub sec_conn_creds: String,
    pub label_host_ip: String,
    pub label_scheme: String,
    pub label_http_port: String,
    pub label_rtsp_port: String,
    pub label_username: String,
    pub label_password: String,
    pub label_enabled: String,
    pub chk_allow_conn: String,
    pub hint_keep_password: String,
    pub err_invalid_http_port: String,
    pub btn_test_conn: String,
    pub btn_save_nvr: String,
    pub btn_save_discover: String,
    pub btn_close: String,
    pub sec_cam_inventory: String,
    pub btn_manual_cam: String,
    pub btn_discover_refresh: String,
    pub empty_cam_inventory: String,
    pub save_nvr_first_hint: String,
    pub col_ch: String,
    pub col_name_alias: String,
    pub col_main: String,
    pub col_sub: String,
    pub col_source: String,
    pub col_status: String,
    pub col_actions: String,
    pub avail_available: String,
    pub avail_unavailable: String,
    pub avail_unknown: String,

    // Manual Camera & Alias Dialogs
    pub dlg_manual_cam_prefix: String,
    pub label_channel_id: String,
    pub label_main_stream_id: String,
    pub label_sub_stream_id: String,
    pub btn_save: String,
    pub dlg_alias_prefix: String,
    pub label_alias_hint: String,
    pub chk_rename_sync_nvr: String,
    pub chk_rename_sync_osd: String,

    // Settings & Security
    pub dlg_settings_title: String,
    pub label_language: String,
    pub btn_reload_langs: String,
    pub hint_language_dir: String,
    pub label_max_streams: String,
    pub label_startup_view: String,
    pub startup_view_none: String,
    pub btn_set_default_view: String,
    pub btn_is_default_view: String,
    pub label_rtsp_transport: String,
    pub tcp_default: String,
    pub sec_security: String,
    pub mode_auto_desc: String,
    pub mode_secure_desc: String,
    pub label_current_pw: String,
    pub label_new_pw: String,
    pub label_confirm_pw: String,
    pub err_pw_mismatch: String,
    pub err_new_pw_mismatch: String,
    pub msg_master_enabled: String,
    pub msg_master_updated: String,
    pub msg_switched_auto: String,
    pub btn_set_master_pw: String,
    pub btn_change_master_pw: String,
    pub btn_switch_auto_mode: String,
    pub hint_unlock_first: String,
    pub btn_backup_sqlite: String,
    pub btn_export_json: String,
    pub btn_save_settings: String,

    // Delete NVR Dialog
    pub dlg_del_nvr_title: String,
    pub dlg_del_nvr_no_views: String,
    pub dlg_del_nvr_affected: String,

    // Playback
    pub btn_back_to_live: String,
    pub playback_fallback_title: String,
    pub btn_today: String,
    pub btn_refresh: String,
    pub btn_play_pause: String,
    pub btn_stop: String,
    pub label_calendar: String,

    // Key recovery banner & About & Lock screen
    pub key_recovery_badge: String,
    pub btn_reset_master_key: String,
    pub about_title: String,
    pub about_subtitle: String,
    pub sec_author_project: String,
    pub label_author: String,
    pub label_email: String,
    pub label_github: String,
    pub label_repo: String,
    pub label_build_version: String,
    pub label_license: String,
    pub label_tech_stack: String,
    pub lock_title: String,
    pub lock_subtitle: String,
    pub label_master_pw: String,
    pub btn_unlock: String,
    pub btn_forgot_master_pw: String,
    pub forgot_title: String,
    pub forgot_desc_1: String,
    pub forgot_desc_2: String,

    // Formatted templates
    pub fmt_offline_summary: String,
    pub fmt_exit_fullscreen: String,
    pub fmt_shrink_confirm: String,
    pub fmt_delete_view_confirm: String,
    pub fmt_delete_nvr_confirm: String,
}

impl Texts {
    pub fn preferred_fonts(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(f) = &self.font {
            let trimmed = f.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
        for f in &self.fonts {
            let trimmed = f.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
                out.push(trimmed.to_string());
            }
        }
        out
    }

    pub fn format_offline_summary(&self, nvrs: usize, views: usize) -> String {
        self.fmt_offline_summary
            .replace("{nvrs}", &nvrs.to_string())
            .replace("{views}", &views.to_string())
    }

    pub fn format_exit_fullscreen(&self, slot_1_based: u8) -> String {
        self.fmt_exit_fullscreen
            .replace("{slot}", &slot_1_based.to_string())
    }

    pub fn format_shrink_confirm(&self, count: u8, dropped: usize) -> String {
        self.fmt_shrink_confirm
            .replace("{count}", &count.to_string())
            .replace("{dropped}", &dropped.to_string())
    }

    pub fn format_delete_view_confirm(&self, name: &str) -> String {
        self.fmt_delete_view_confirm.replace("{name}", name)
    }

    pub fn format_delete_nvr_confirm(&self, name: &str) -> String {
        self.fmt_delete_nvr_confirm.replace("{name}", name)
    }
}

#[derive(Debug, Clone)]
pub struct LanguagePack {
    pub code: String,
    pub texts: Arc<Texts>,
}

pub struct LanguageRegistry {
    dir: PathBuf,
    packs: Vec<LanguagePack>,
    by_code: HashMap<String, usize>,
    fallback: Arc<Texts>,
}

impl LanguageRegistry {
    /// Resolves `<exe_dir>/language/` (or `./language/` fallback), creates default JSON files if missing,
    /// and loads all `*.json` language packs.
    pub fn load_default_and_disk() -> Self {
        let dir = resolve_language_dir();
        Self::load_from_dir(dir)
    }

    pub fn load_from_dir(dir: PathBuf) -> Self {
        let fallback_vi = parse_pack("vi", BUILTIN_VI_JSON).expect("builtin vi.json must parse");
        let fallback_en = parse_pack("en", BUILTIN_EN_JSON).expect("builtin en.json must parse");

        let mut reg = Self {
            dir,
            packs: vec![fallback_vi.clone(), fallback_en],
            by_code: HashMap::new(),
            fallback: Arc::clone(&fallback_vi.texts),
        };
        reg.rebuild_index();
        reg.reload();
        reg
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn reload(&mut self) {
        ensure_default_language_files(&self.dir);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };

        let mut loaded: Vec<LanguagePack> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file()
                || !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let code = stem.trim().to_ascii_lowercase();
            if code.is_empty() {
                continue;
            }
            match std::fs::read_to_string(&path) {
                Ok(raw) => match parse_pack(&code, raw.trim_start_matches('\u{feff}')) {
                    Ok(pack) => loaded.push(pack),
                    Err(err) => {
                        tracing::warn!(file = %path.display(), error = %err, "Failed to parse language file");
                    }
                },
                Err(err) => {
                    tracing::warn!(file = %path.display(), error = %err, "Failed to read language file");
                }
            }
        }

        if loaded.is_empty() {
            return;
        }

        // Ensure vi and en exist in memory even if deleted/corrupted on disk
        if !loaded.iter().any(|p| p.code == "vi")
            && let Ok(vi) = parse_pack("vi", BUILTIN_VI_JSON)
        {
            loaded.push(vi);
        }
        if !loaded.iter().any(|p| p.code == "en")
            && let Ok(en) = parse_pack("en", BUILTIN_EN_JSON)
        {
            loaded.push(en);
        }

        loaded.sort_by(|a, b| {
            let rank = |c: &str| match c {
                "vi" => 0,
                "en" => 1,
                _ => 2,
            };
            rank(&a.code)
                .cmp(&rank(&b.code))
                .then_with(|| a.code.cmp(&b.code))
        });

        self.packs = loaded;
        self.rebuild_index();
    }

    pub fn packs(&self) -> &[LanguagePack] {
        &self.packs
    }

    pub fn get(&self, code: &str) -> Arc<Texts> {
        let key = code.trim().to_ascii_lowercase();
        if let Some(&idx) = self.by_code.get(&key) {
            return Arc::clone(&self.packs[idx].texts);
        }
        if let Some(&idx) = self.by_code.get("vi") {
            return Arc::clone(&self.packs[idx].texts);
        }
        self.packs
            .first()
            .map(|p| Arc::clone(&p.texts))
            .unwrap_or_else(|| Arc::clone(&self.fallback))
    }

    fn rebuild_index(&mut self) {
        self.by_code.clear();
        for (idx, pack) in self.packs.iter().enumerate() {
            self.by_code.insert(pack.code.clone(), idx);
        }
    }
}

pub fn resolve_language_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join("language");
    }
    PathBuf::from("language")
}

fn ensure_default_language_files(dir: &Path) {
    if let Err(err) = std::fs::create_dir_all(dir) {
        tracing::warn!(dir = %dir.display(), error = %err, "Failed to create language directory");
        return;
    }
    let vi_path = dir.join("vi.json");
    if !vi_path.exists() {
        let _ = std::fs::write(&vi_path, BUILTIN_VI_JSON);
    }
    let en_path = dir.join("en.json");
    if !en_path.exists() {
        let _ = std::fs::write(&en_path, BUILTIN_EN_JSON);
    }
}

fn parse_pack(code: &str, raw_json: &str) -> Result<LanguagePack, String> {
    let base_raw = if code == "vi" {
        BUILTIN_VI_JSON
    } else {
        BUILTIN_EN_JSON
    };
    let mut base_val: Value =
        serde_json::from_str(base_raw).map_err(|e| format!("builtin fallback parse error: {e}"))?;
    let override_val: Value =
        serde_json::from_str(raw_json).map_err(|e| format!("json parse error: {e}"))?;

    if let (Value::Object(base_map), Value::Object(ovr_map)) = (&mut base_val, override_val) {
        for (k, v) in ovr_map {
            base_map.insert(k, v);
        }
    } else {
        return Err("language file root must be a JSON object".to_string());
    }

    let mut texts: Texts =
        serde_json::from_value(base_val).map_err(|e| format!("schema error: {e}"))?;
    if texts.short_label.trim().is_empty() {
        texts.short_label = code.to_ascii_uppercase();
    }
    if texts.language_name.trim().is_empty() {
        texts.language_name = code.to_ascii_uppercase();
    }

    Ok(LanguagePack {
        code: code.to_string(),
        texts: Arc::new(texts),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn loads_external_languages_and_merges_partial_custom_pack() {
        let dir = TempDir::new().expect("temp dir");
        let lang_dir = dir.path().join("language");
        let mut reg = LanguageRegistry::load_from_dir(lang_dir.clone());

        assert!(lang_dir.join("vi.json").exists());
        assert!(lang_dir.join("en.json").exists());
        assert_eq!(reg.get("vi").btn_settings, "Cài đặt");
        assert_eq!(reg.get("en").btn_settings, "Settings");

        // Add custom language file with only a few overrides; missing keys fall back cleanly.
        std::fs::write(
            lang_dir.join("fr.json"),
            r#"{"language_name": "Français", "short_label": "FR", "btn_settings": "Paramètres"}"#,
        )
        .expect("write fr.json");

        reg.reload();
        assert_eq!(reg.packs().len(), 3);
        let fr = reg.get("fr");
        assert_eq!(fr.btn_settings, "Paramètres");
        assert_eq!(fr.short_label, "FR");
        assert!(!fr.btn_cancel.is_empty());
    }
}
