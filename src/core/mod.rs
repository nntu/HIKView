//! Pure domain models, errors, and secret-redaction helpers.
//!
//! This module MUST remain independent of UI, FFI, and network crates.

pub mod config_ini;
pub mod export;

use std::collections::HashSet;

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// Canonical errors for core domain operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid layout {0}; expected 1, 4, 9, or 16")]
    InvalidLayout(u8),

    #[error("invalid slot position {position} for layout {layout}")]
    InvalidSlotPosition { position: u8, layout: u8 },

    #[error("duplicate slot position {0}")]
    DuplicateSlotPosition(u8),

    #[error("invalid port {0}; expected 1..=65535")]
    InvalidPort(u16),

    #[error("empty host")]
    EmptyHost,

    #[error("empty device name")]
    EmptyDeviceName,

    #[error("empty view name")]
    EmptyViewName,

    #[error("empty username")]
    EmptyUsername,
}

/// Supported HTTP schemes for ISAPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpScheme {
    Http,
    Https,
}

impl HttpScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("http") {
            Some(Self::Http)
        } else if raw.eq_ignore_ascii_case("https") {
            Some(Self::Https)
        } else {
            None
        }
    }
}

/// Supported grid layouts in P0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum GridLayout {
    One = 1,
    Four = 4,
    Nine = 9,
    Sixteen = 16,
}

impl GridLayout {
    pub fn try_from_u8(value: u8) -> Result<Self, CoreError> {
        match value {
            1 => Ok(Self::One),
            4 => Ok(Self::Four),
            9 => Ok(Self::Nine),
            16 => Ok(Self::Sixteen),
            other => Err(CoreError::InvalidLayout(other)),
        }
    }

    pub fn count(self) -> u8 {
        self as u8
    }

    pub fn cols(self) -> usize {
        match self {
            Self::One => 1,
            Self::Four => 2,
            Self::Nine => 3,
            Self::Sixteen => 4,
        }
    }
}

/// Stream quality preference for a View slot or POC stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamQuality {
    Auto,
    Main,
    Sub,
}

impl StreamQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Main => "main",
            Self::Sub => "sub",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("auto") {
            Some(Self::Auto)
        } else if raw.eq_ignore_ascii_case("main") {
            Some(Self::Main)
        } else if raw.eq_ignore_ascii_case("sub") {
            Some(Self::Sub)
        } else {
            None
        }
    }

    /// Resolves `Auto` according to HikView adaptive quality rules:
    /// `Grid 1` and `Fullscreen` -> `Main`; `Grid 4/9/16` -> `Sub`.
    pub fn resolve(self, layout: GridLayout, fullscreen: bool) -> ResolvedQuality {
        match self {
            Self::Main => ResolvedQuality::Main,
            Self::Sub => ResolvedQuality::Sub,
            Self::Auto => {
                if fullscreen || layout == GridLayout::One {
                    ResolvedQuality::Main
                } else {
                    ResolvedQuality::Sub
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResolvedQuality {
    Main,
    Sub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraSource {
    Discovered,
    Manual,
}

impl CameraSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Manual => "manual",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("discovered") {
            Some(Self::Discovered)
        } else if raw.eq_ignore_ascii_case("manual") {
            Some(Self::Manual)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Unknown,
    Available,
    Unavailable,
}

impl Availability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Available => "available",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("unknown") {
            Some(Self::Unknown)
        } else if raw.eq_ignore_ascii_case("available") {
            Some(Self::Available)
        } else if raw.eq_ignore_ascii_case("unavailable") {
            Some(Self::Unavailable)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RtspTransport {
    Tcp,
    Udp,
}

impl RtspTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("tcp") {
            Some(Self::Tcp)
        } else if raw.eq_ignore_ascii_case("udp") {
            Some(Self::Udp)
        } else {
            None
        }
    }
}

/// Persistent NVR/DVR/IPC device metadata (never holds plaintext passwords).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub http_scheme: HttpScheme,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub username: String,
    pub has_credentials: bool,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub channel_count: Option<i64>,
    pub enabled: bool,
    pub last_successful_sync: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Validated input for creating or updating a device.
pub struct DeviceUpsert {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub http_scheme: HttpScheme,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub username: String,
    /// `Some` replaces/sets encrypted credentials; `None` keeps existing credentials on update (or leaves unconfigured on insert).
    pub password: Option<SecretString>,
    pub enabled: bool,
}

impl DeviceUpsert {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.name.trim().is_empty() {
            return Err(CoreError::EmptyDeviceName);
        }
        if self.host.trim().is_empty() {
            return Err(CoreError::EmptyHost);
        }
        if self.http_port == 0 {
            return Err(CoreError::InvalidPort(self.http_port));
        }
        if self.rtsp_port == 0 {
            return Err(CoreError::InvalidPort(self.rtsp_port));
        }
        if self.username.trim().is_empty() {
            return Err(CoreError::EmptyUsername);
        }
        Ok(())
    }
}

/// Persistent Camera Registry entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Camera {
    pub id: Uuid,
    pub device_id: Uuid,
    pub channel_id: String,
    pub name: String,
    pub alias: Option<String>,
    pub main_stream_id: Option<String>,
    pub sub_stream_id: Option<String>,
    pub source: CameraSource,
    pub availability: Availability,
    pub enabled: bool,
    pub last_seen: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl Camera {
    /// Display name prefers user-defined alias over discovery name.
    pub fn display_name(&self) -> &str {
        self.alias
            .as_deref()
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(&self.name)
    }
}

/// Late-bound View slot (stores only `camera_id` and `quality`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSlot {
    pub position: u8,
    pub camera_id: Option<Uuid>,
    pub quality: StreamQuality,
}

/// Saved Custom View.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub id: Uuid,
    pub name: String,
    pub layout: GridLayout,
    pub sort_order: i64,
    pub slots: Vec<ViewSlot>,
    pub created_at: String,
    pub updated_at: String,
}

impl View {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.name.trim().is_empty() {
            return Err(CoreError::EmptyViewName);
        }
        let max_slots = self.layout.count();
        let mut seen = HashSet::with_capacity(self.slots.len());
        for slot in &self.slots {
            if slot.position >= max_slots {
                return Err(CoreError::InvalidSlotPosition {
                    position: slot.position,
                    layout: max_slots,
                });
            }
            if !seen.insert(slot.position) {
                return Err(CoreError::DuplicateSlotPosition(slot.position));
            }
        }
        Ok(())
    }
}

pub const DEFAULT_UI_LANGUAGE: &str = "vi";

fn default_ui_language() -> String {
    DEFAULT_UI_LANGUAGE.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub startup_view_id: Option<Uuid>,
    pub max_active_streams: usize,
    pub rtsp_transport: RtspTransport,
    #[serde(default = "default_ui_language")]
    pub ui_language: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            startup_view_id: None,
            max_active_streams: 16,
            rtsp_transport: RtspTransport::Tcp,
            ui_language: default_ui_language(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceReachability {
    Unknown,
    Reachable,
    AuthError,
    Offline,
}

/// Formats a host/IP for URI authorities, wrapping bare IPv6 addresses in brackets.
pub fn format_host_authority(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    }
}

/// Redacts `username:password@` userinfo from URLs before logging or displaying errors.
pub fn redact_url_userinfo(input: &str) -> String {
    let Some(scheme_end) = input.find("://") else {
        return input.to_string();
    };
    let after_scheme = &input[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(at_pos) = authority.rfind('@') {
        let mut out = String::with_capacity(input.len());
        out.push_str(&input[..scheme_end + 3]);
        out.push_str("***:***@");
        out.push_str(&after_scheme[at_pos + 1..]);
        out
    } else {
        input.to_string()
    }
}

/// Percent-encodes RTSP userinfo (username/password) per RFC 3986 unreserved set.
pub fn percent_encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(hex_digit(byte >> 4));
                out.push(hex_digit(byte & 0x0f));
            }
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_quality_matches_contract() {
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::One, false),
            ResolvedQuality::Main
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Four, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Nine, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Sixteen, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Sixteen, true),
            ResolvedQuality::Main
        );
        assert_eq!(
            StreamQuality::Sub.resolve(GridLayout::One, true),
            ResolvedQuality::Sub
        );
    }

    #[test]
    fn redacts_rtsp_credentials() {
        let url = "rtsp://admin:P@ss:word1@192.168.1.64:554/Streaming/channels/102";
        assert_eq!(
            redact_url_userinfo(url),
            "rtsp://***:***@192.168.1.64:554/Streaming/channels/102"
        );
        assert_eq!(
            redact_url_userinfo("rtsp://192.168.1.64:554/Streaming/channels/102"),
            "rtsp://192.168.1.64:554/Streaming/channels/102"
        );
    }

    #[test]
    fn percent_encodes_special_password_chars() {
        assert_eq!(percent_encode_userinfo("P@ss:/#%1"), "P%40ss%3A%2F%23%251");
    }

    #[test]
    fn validates_view_slots_and_duplicates() {
        let valid = View {
            id: Uuid::new_v4(),
            name: "Main 4".to_string(),
            layout: GridLayout::Four,
            sort_order: 0,
            slots: vec![
                ViewSlot {
                    position: 0,
                    camera_id: None,
                    quality: StreamQuality::Auto,
                },
                ViewSlot {
                    position: 3,
                    camera_id: None,
                    quality: StreamQuality::Main,
                },
            ],
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert!(valid.validate().is_ok());

        let mut out_of_bounds = valid.clone();
        out_of_bounds.slots.push(ViewSlot {
            position: 4,
            camera_id: None,
            quality: StreamQuality::Auto,
        });
        assert!(matches!(
            out_of_bounds.validate(),
            Err(CoreError::InvalidSlotPosition {
                position: 4,
                layout: 4
            })
        ));

        let mut dup = valid;
        dup.slots.push(ViewSlot {
            position: 0,
            camera_id: None,
            quality: StreamQuality::Sub,
        });
        assert!(matches!(
            dup.validate(),
            Err(CoreError::DuplicateSlotPosition(0))
        ));
    }
}
