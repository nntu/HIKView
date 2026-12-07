//! Lightweight `config.ini` reader for runtime logging settings (`level`, `file`).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoggingIniConfig {
    pub debug: bool,
    pub level: Option<String>,
    pub file: Option<String>,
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
                _ => {}
            }
        }
    }

    cfg
}

/// Searches for `config.ini` next to the executable, in CWD, or in `data_dir`.
pub fn load_logging_ini(data_dir: &Path) -> Option<(PathBuf, LoggingIniConfig)> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("config.ini"));
    }
    candidates.push(PathBuf::from("config.ini"));
    candidates.push(data_dir.join("config.ini"));

    for path in candidates {
        if path.is_file()
            && let Ok(content) = std::fs::read_to_string(&path)
        {
            return Some((path, parse_logging_ini(&content)));
        }
    }
    None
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
}
