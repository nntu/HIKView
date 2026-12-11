//! Lightweight `config.ini` reader for runtime logging settings (`level`, `file`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{Duration, Local, NaiveDate};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoggingIniConfig {
    pub debug: bool,
    pub level: Option<String>,
    pub file: Option<String>,
    pub retention_days: Option<u32>,
}

/// Parses `[logging]` `level=...` and `file=...` keys from an INI string.
pub fn parse_logging_ini(content: &str) -> LoggingIniConfig {
    let mut cfg = LoggingIniConfig::default();
    let mut in_logging_section = true;

    for raw_line in content.lines() {
        let line = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1].trim();
            in_logging_section = section.eq_ignore_ascii_case("logging");
            continue;
        }
        if !in_logging_section {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim().to_ascii_lowercase();
            let val = val.trim().trim_matches('"').trim_matches('\'').to_string();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "debug" => {
                    cfg.debug = val.eq_ignore_ascii_case("true")
                        || val == "1"
                        || val.eq_ignore_ascii_case("yes");
                }
                "level" | "rust_log" => cfg.level = Some(val),
                "file" | "log_file" => cfg.file = Some(val),
                "retention_days" => {
                    if let Ok(days) = val.parse::<u32>() {
                        cfg.retention_days = Some(days);
                    }
                }
                _ => {}
            }
        }
    }

    cfg
}

/// Searches for `config.ini` next to the executable, in CWD, or in `data_dir`.
fn find_config_ini_candidates(data_dir: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("config.ini"));
    }
    candidates.push(PathBuf::from("config.ini"));
    candidates.push(data_dir.join("config.ini"));
    candidates
}

pub fn load_logging_ini(data_dir: &Path) -> Option<(PathBuf, LoggingIniConfig)> {
    for path in find_config_ini_candidates(data_dir) {
        if path.is_file()
            && let Ok(content) = std::fs::read_to_string(&path)
        {
            return Some((path, parse_logging_ini(&content)));
        }
    }
    None
}

/// Parses `[ui]` `language=...` from an INI string.
pub fn parse_ui_language_ini(content: &str) -> Option<String> {
    let mut section = String::new();
    for raw_line in content.lines() {
        let line = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if (section.is_empty() || section == "ui" || section == "general")
            && let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("language")
        {
            let cleaned = val
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_ascii_lowercase();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

pub fn load_ui_language_ini(data_dir: &Path) -> Option<String> {
    for path in find_config_ini_candidates(data_dir) {
        if path.is_file()
            && let Ok(content) = std::fs::read_to_string(&path)
            && let Some(lang) = parse_ui_language_ini(&content)
        {
            return Some(lang);
        }
    }
    None
}

/// Updates or inserts `[ui] language=<lang>` inside `config.ini` while preserving existing sections.
pub fn update_ui_language_ini_content(content: &str, lang: &str) -> String {
    let normalized = lang.trim().to_ascii_lowercase();
    let mut lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    let mut section = String::new();
    let mut ui_section_idx: Option<usize> = None;
    let mut updated = false;

    for (idx, raw) in lines.iter_mut().enumerate() {
        let trimmed = raw.split(['#', ';']).next().unwrap_or("").trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            if section == "ui" {
                ui_section_idx = Some(idx);
            }
            continue;
        }
        if section == "ui"
            && let Some((key, _)) = trimmed.split_once('=')
            && key.trim().eq_ignore_ascii_case("language")
        {
            *raw = format!("language={normalized}");
            updated = true;
            break;
        }
    }

    if !updated {
        if let Some(sec_idx) = ui_section_idx {
            lines.insert(sec_idx + 1, format!("language={normalized}"));
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[ui]".to_string());
            lines.push(format!("language={normalized}"));
        }
    }

    let mut out = lines.join("\n");
    if content.ends_with('\n') || !out.is_empty() {
        out.push('\n');
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIniConfig {
    pub enabled: bool,
    pub interval_secs: u64,
    pub retention_days: u64,
}

impl Default for TelemetryIniConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 30,
            retention_days: 7,
        }
    }
}

/// Parses `[telemetry]` `enabled`, `interval_secs`, `retention_days` from an INI string.
pub fn parse_telemetry_ini(content: &str) -> TelemetryIniConfig {
    let mut cfg = TelemetryIniConfig::default();
    let mut section = String::new();
    for raw_line in content.lines() {
        let line = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if section == "telemetry"
            && let Some((key, val)) = line.split_once('=')
        {
            let key = key.trim().to_ascii_lowercase();
            let val = val.trim().trim_matches('"').trim_matches('\'');
            match key.as_str() {
                "enabled" => {
                    cfg.enabled = val.eq_ignore_ascii_case("true")
                        || val == "1"
                        || val.eq_ignore_ascii_case("yes");
                }
                "interval_secs" => {
                    if let Ok(v) = val.parse::<u64>() {
                        cfg.interval_secs = v.clamp(5, 3600);
                    }
                }
                "retention_days" => {
                    if let Ok(v) = val.parse::<u64>() {
                        cfg.retention_days = v.clamp(1, 365);
                    }
                }
                _ => {}
            }
        }
    }
    cfg
}

pub fn load_telemetry_ini(data_dir: &Path) -> TelemetryIniConfig {
    for path in find_config_ini_candidates(data_dir) {
        if path.is_file()
            && let Ok(content) = std::fs::read_to_string(&path)
        {
            return parse_telemetry_ini(&content);
        }
    }
    TelemetryIniConfig::default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseIniConfig {
    /// Number of concurrent read-only SQLite connections in the local read pool (1..=16).
    pub read_pool_size: usize,
    /// When true, opens `hikview.db` in read-only mode (for shared multi-viewer deployments).
    pub read_only: bool,
}

impl Default for DatabaseIniConfig {
    fn default() -> Self {
        Self {
            read_pool_size: 4,
            read_only: false,
        }
    }
}

/// Parses `[database]` `read_pool_size` and `read_only` from an INI string.
pub fn parse_database_ini(content: &str) -> DatabaseIniConfig {
    let mut cfg = DatabaseIniConfig::default();
    let mut section = String::new();
    for raw_line in content.lines() {
        let line = raw_line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if section == "database"
            && let Some((key, val)) = line.split_once('=')
        {
            let key = key.trim().to_ascii_lowercase();
            let val = val.trim().trim_matches('"').trim_matches('\'');
            match key.as_str() {
                "read_pool_size" => {
                    if let Ok(v) = val.parse::<usize>() {
                        cfg.read_pool_size = v.clamp(1, 16);
                    }
                }
                "read_only" => {
                    cfg.read_only = val.eq_ignore_ascii_case("true")
                        || val == "1"
                        || val.eq_ignore_ascii_case("yes");
                }
                _ => {}
            }
        }
    }
    cfg
}

pub fn load_database_ini(data_dir: &Path) -> DatabaseIniConfig {
    let mut cfg = DatabaseIniConfig::default();
    for path in find_config_ini_candidates(data_dir) {
        if path.is_file()
            && let Ok(content) = std::fs::read_to_string(&path)
        {
            cfg = parse_database_ini(&content);
            break;
        }
    }
    if let Ok(v) = std::env::var("HIKVIEW_DB_READ_POOL_SIZE")
        && let Ok(parsed) = v.trim().parse::<usize>()
    {
        cfg.read_pool_size = parsed.clamp(1, 16);
    }
    if let Ok(v) = std::env::var("HIKVIEW_DB_READ_ONLY") {
        let val = v.trim();
        cfg.read_only =
            val.eq_ignore_ascii_case("true") || val == "1" || val.eq_ignore_ascii_case("yes");
    }
    cfg
}

pub fn save_ui_language_ini(data_dir: &Path, lang: &str) -> Result<PathBuf, std::io::Error> {
    let candidates = find_config_ini_candidates(data_dir);
    let target = candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone());

    let existing = std::fs::read_to_string(&target).unwrap_or_default();
    let next = update_ui_language_ini_content(&existing, lang);
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&target, next)?;
    Ok(target)
}

/// Resolves `(log_dir, file_stem, extension)` for daily-rotated log files.
/// Bare filenames (e.g. `hikview.log`) or omitted values default to `<base_dir>/logs/`.
pub fn resolve_daily_log_target(
    base_dir: &Path,
    configured_file: Option<&str>,
) -> (PathBuf, String, String) {
    let Some(raw) = configured_file.map(str::trim).filter(|s| !s.is_empty()) else {
        return (
            base_dir.join("logs"),
            "hikview".to_string(),
            "log".to_string(),
        );
    };

    let p = PathBuf::from(raw);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("hikview")
        .to_string();
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("log")
        .to_string();

    let dir = if p.is_absolute() {
        p.parent().unwrap_or(base_dir).to_path_buf()
    } else if let Some(parent) = p.parent().filter(|par| !par.as_os_str().is_empty()) {
        base_dir.join(parent)
    } else {
        base_dir.join("logs")
    };

    (dir, stem, ext)
}

/// Daily-rotating log file writer (`<dir>/<stem>-YYYY-MM-DD.<ext>`).
pub struct DailyLogFile {
    dir: PathBuf,
    stem: String,
    ext: String,
    retention_days: u32,
    current_date: Option<NaiveDate>,
    file: Option<File>,
}

impl DailyLogFile {
    pub fn new(dir: PathBuf, stem: String, ext: String, retention_days: u32) -> Self {
        Self {
            dir,
            stem,
            ext,
            retention_days,
            current_date: None,
            file: None,
        }
    }

    pub fn path_for_date(&self, date: NaiveDate) -> PathBuf {
        self.dir.join(format!(
            "{}-{}.{}",
            self.stem,
            date.format("%Y-%m-%d"),
            self.ext
        ))
    }

    fn ensure_file_for_date(&mut self, date: NaiveDate) -> io::Result<&mut File> {
        if self.current_date != Some(date) || self.file.is_none() {
            if let Some(mut prev) = self.file.take() {
                let _ = prev.flush();
            }
            fs::create_dir_all(&self.dir)?;
            let path = self.path_for_date(date);
            let opened = OpenOptions::new().create(true).append(true).open(&path)?;
            self.current_date = Some(date);
            self.file = Some(opened);
            if self.retention_days > 0 {
                self.prune_old_logs(date);
            }
        }
        Ok(self.file.as_mut().expect("log file just opened"))
    }

    fn prune_old_logs(&self, today: NaiveDate) {
        let cutoff = today - Duration::days(i64::from(self.retention_days));
        let prefix = format!("{}-", self.stem);
        let suffix = format!(".{}", self.ext);
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            let Some(date_str) = rest.strip_suffix(&suffix) else {
                continue;
            };
            if let Ok(file_date) = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
                && file_date < cutoff
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn write_for_date(&mut self, date: NaiveDate, buf: &[u8]) -> io::Result<usize> {
        let file = self.ensure_file_for_date(date)?;
        file.write_all(buf)?;
        Ok(buf.len())
    }
}

impl Write for DailyLogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let today = Local::now().date_naive();
        self.write_for_date(today, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_logging_section_and_ignores_comments() {
        let ini = r#"
# HikView runtime config
[logging]
debug = true
level = hikview=debug,warn ; verbose hikview logs
file = hikview.log

[other]
level = ignore_me
"#;
        let cfg = parse_logging_ini(ini);
        assert!(cfg.debug);
        assert_eq!(cfg.level.as_deref(), Some("hikview=debug,warn"));
        assert_eq!(cfg.file.as_deref(), Some("hikview.log"));
    }

    #[test]
    fn parses_and_updates_ui_language_while_preserving_logging() {
        let ini = "[logging]\ndebug=false\nlevel=warn\n";
        assert_eq!(parse_ui_language_ini(ini), None);
        let updated = update_ui_language_ini_content(ini, "en");
        assert_eq!(parse_ui_language_ini(&updated).as_deref(), Some("en"));
        assert!(parse_logging_ini(&updated).level.as_deref() == Some("warn"));

        let updated2 = update_ui_language_ini_content(&updated, "vi");
        assert_eq!(parse_ui_language_ini(&updated2).as_deref(), Some("vi"));
    }

    #[test]
    fn daily_log_file_rotates_by_date_in_logs_dir_and_prunes_old_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (dir, stem, ext) = resolve_daily_log_target(tmp.path(), Some("hikview.log"));
        assert_eq!(dir, tmp.path().join("logs"));
        assert_eq!(stem, "hikview");
        assert_eq!(ext, "log");

        let mut writer = DailyLogFile::new(dir.clone(), stem, ext, 7);
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();

        writer.write_for_date(d1, b"day1\n").expect("write d1");
        writer.write_for_date(d2, b"day2\n").expect("write d2");
        writer.flush().expect("flush");

        // d1 (Dec 1) is 8 days older than d2 (Dec 9) -> pruned with retention_days=7.
        assert!(!dir.join("hikview-2026-12-01.log").exists());
        assert_eq!(
            fs::read_to_string(dir.join("hikview-2026-12-09.log")).expect("read d2"),
            "day2\n"
        );
    }
}
