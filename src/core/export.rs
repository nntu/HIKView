//! Secret-free JSON configuration import/export matching `config/example.json`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::{CameraSource, HttpScheme, StreamQuality};

pub const CONFIG_EXPORT_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigExport {
    pub format_version: u32,
    pub exported_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub devices: Vec<ExportedDevice>,
    pub views: Vec<ExportedView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedDevice {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub http_scheme: HttpScheme,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub username: String,
    pub enabled: bool,
    pub cameras: Vec<ExportedCamera>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedCamera {
    pub id: Uuid,
    pub channel_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_stream_id: Option<String>,
    pub source: CameraSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedView {
    pub id: Uuid,
    pub name: String,
    pub layout: u8,
    pub slots: Vec<ExportedSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedSlot {
    pub position: u8,
    pub camera_id: Option<Uuid>,
    pub quality: StreamQuality,
}

impl ConfigExport {
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE_JSON: &str = include_str!("../../config/example.json");

    #[test]
    fn parses_and_roundtrips_example_config_without_secrets() {
        let parsed = ConfigExport::from_json_str(EXAMPLE_JSON).expect("parse example.json");
        assert_eq!(parsed.format_version, CONFIG_EXPORT_FORMAT_VERSION);
        assert_eq!(parsed.devices.len(), 1);
        assert_eq!(parsed.devices[0].cameras.len(), 2);
        assert_eq!(parsed.views.len(), 1);

        let serialized = parsed.to_json_pretty().expect("serialize");
        assert!(!serialized.contains("\"password\""));
        assert!(!serialized.contains("\"password_ciphertext\""));
    }
}
