//! Hikvision ISAPI client over HTTP/HTTPS with Digest authentication and bounded XML parsing.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use chrono::{DateTime, Utc};
use quick_xml::events::{BytesEnd, BytesText, Event};
use quick_xml::{Reader, Writer};
use reqwest::Method;
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::redirect::Policy;
use secrecy::SecretString;
use thiserror::Error;
use uuid::Uuid;

use crate::core::format_host_authority;
use crate::providers::digest::DigestChallenge;

const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEARCH_PAGES: usize = 100;
const DEFAULT_PAGE_SIZE: usize = 50;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("invalid endpoint: {0}")]
    InvalidEndpoint(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("request timed out")]
    Timeout,

    #[error("TLS/certificate error: {0}")]
    Tls(String),

    #[error("authentication failed (HTTP 401)")]
    Auth,

    #[error("permission denied (HTTP 403)")]
    Permission,

    #[error("unsupported ISAPI endpoint (HTTP {0})")]
    UnsupportedApi(u16),

    #[error("unexpected HTTP status {0}")]
    HttpStatus(u16),

    #[error("ISAPI response exceeded maximum allowed size ({0} bytes)")]
    ResponseTooLarge(usize),

    #[error("XML parse error: {0}")]
    XmlParse(String),

    #[error("invalid or untrusted playbackURI: {0}")]
    InvalidPlaybackUri(String),

    #[error("ISAPI rejected request (status {status_code}: {status_string})")]
    IsapiRejected {
        status_code: u32,
        status_string: String,
        sub_status_code: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsapiScheme {
    Http,
    Https,
}

impl IsapiScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IsapiEndpoint {
    pub scheme: IsapiScheme,
    pub host: String,
    pub port: u16,
    pub allow_invalid_tls: bool,
    pub timeout: Duration,
}

impl IsapiEndpoint {
    pub fn new(
        scheme: IsapiScheme,
        host: impl Into<String>,
        port: u16,
    ) -> Result<Self, ProviderError> {
        let host = host.into().trim().to_string();
        if host.is_empty() {
            return Err(ProviderError::InvalidEndpoint("empty host".to_string()));
        }
        if port == 0 {
            return Err(ProviderError::InvalidEndpoint(
                "port must be 1..=65535".to_string(),
            ));
        }
        Ok(Self {
            scheme,
            host,
            port,
            allow_invalid_tls: false,
            timeout: Duration::from_secs(10),
        })
    }

    pub fn base_url(&self) -> String {
        let host_part = format_host_authority(&self.host);
        format!("{}://{}:{}", self.scheme.as_str(), host_part, self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device_name: Option<String>,
    pub device_type: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub firmware_version: Option<String>,
    pub firmware_released_date: Option<String>,
    pub mac_address: Option<String>,
}

impl DeviceInfo {
    /// Combines `device_type` and `model` into a concise recorder label (e.g. `NVR · DS-7608NI`).
    pub fn formatted_model(&self) -> Option<String> {
        match (
            self.device_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            self.model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(dt), Some(m)) if !m.contains(dt) => Some(format!("{dt} · {m}")),
            (_, Some(m)) => Some(m.to_string()),
            (Some(dt), None) => Some(dt.to_string()),
            (None, None) => None,
        }
    }

    /// Combines `firmware_version` and `firmware_released_date` when available.
    pub fn formatted_firmware(&self) -> Option<String> {
        match (
            self.firmware_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            self.firmware_released_date
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(v), Some(d)) => Some(format!("{v} ({d})")),
            (Some(v), None) => Some(v.to_string()),
            (None, Some(d)) => Some(d.to_string()),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputProxyChannel {
    pub id: String,
    pub name: String,
    pub enabled: Option<bool>,
    pub source_ip: Option<String>,
    pub manage_port: Option<u16>,
    pub proxy_protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputProxyStatus {
    pub id: String,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamingChannel {
    pub id: String,
    pub channel_name: Option<String>,
    pub enabled: Option<bool>,
    pub video_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub max_fps: Option<u32>,
    pub constant_bitrate_kbps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCamera {
    pub channel_id: String,
    pub name: String,
    pub main_stream_id: Option<String>,
    pub sub_stream_id: Option<String>,
    pub online: Option<bool>,
    pub codec: Option<String>,
    pub resolution: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryReport {
    pub device_info: DeviceInfo,
    pub cameras: Vec<DiscoveredCamera>,
    pub complete: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RecordingSearchRequest {
    pub track_id: String,
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    pub page_size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingSegment {
    pub track_id: String,
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    pub playback_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingSearchResult {
    pub segments: Vec<RecordingSegment>,
    pub pages_fetched: usize,
    pub total_matches_reported: Option<usize>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsapiResponseStatus {
    pub status_code: u32,
    pub status_string: String,
    pub sub_status_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointUpdateStatus {
    Updated,
    Unchanged,
    Unsupported,
    PermissionDenied,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraRenameReport {
    pub input_proxy_channel: EndpointUpdateStatus,
    pub input_proxy_video: EndpointUpdateStatus,
    pub osd_overlay: EndpointUpdateStatus,
    pub warnings: Vec<String>,
}

impl CameraRenameReport {
    pub fn any_succeeded(&self) -> bool {
        matches!(
            self.input_proxy_channel,
            EndpointUpdateStatus::Updated | EndpointUpdateStatus::Unchanged
        ) || matches!(
            self.input_proxy_video,
            EndpointUpdateStatus::Updated | EndpointUpdateStatus::Unchanged
        ) || matches!(
            self.osd_overlay,
            EndpointUpdateStatus::Updated | EndpointUpdateStatus::Unchanged
        )
    }
}

pub struct IsapiClient {
    endpoint: IsapiEndpoint,
    username: String,
    password: SecretString,
    http: reqwest::Client,
    cached_auth: std::sync::Mutex<Option<(DigestChallenge, u32)>>,
}

impl IsapiClient {
    pub fn new(
        endpoint: IsapiEndpoint,
        username: impl Into<String>,
        password: SecretString,
    ) -> Result<Self, ProviderError> {
        let mut builder = reqwest::Client::builder()
            .redirect(Policy::none())
            .connect_timeout(endpoint.timeout)
            .timeout(endpoint.timeout);

        if endpoint.allow_invalid_tls {
            builder = builder.danger_accept_invalid_certs(true);
        }

        let http = builder
            .build()
            .map_err(|e| ProviderError::InvalidEndpoint(e.to_string()))?;

        Ok(Self {
            endpoint,
            username: username.into(),
            password,
            http,
            cached_auth: std::sync::Mutex::new(None),
        })
    }

    pub fn endpoint(&self) -> &IsapiEndpoint {
        &self.endpoint
    }

    /// Probes `/ISAPI/System/deviceInfo` to verify connectivity, TLS, and Digest authentication.
    pub async fn get_device_info(&self) -> Result<DeviceInfo, ProviderError> {
        let xml = self
            .send_digest_request(Method::GET, "/ISAPI/System/deviceInfo", None)
            .await?;
        parse_device_info_xml(&xml)
    }

    pub async fn get_input_proxy_channels(&self) -> Result<Vec<InputProxyChannel>, ProviderError> {
        let xml = self
            .send_digest_request(Method::GET, "/ISAPI/ContentMgmt/InputProxy/channels", None)
            .await?;
        parse_input_proxy_channels_xml(&xml)
    }

    pub async fn get_input_proxy_status(&self) -> Result<Vec<InputProxyStatus>, ProviderError> {
        let xml = self
            .send_digest_request(
                Method::GET,
                "/ISAPI/ContentMgmt/InputProxy/channels/status",
                None,
            )
            .await?;
        parse_input_proxy_status_xml(&xml)
    }

    pub async fn get_streaming_channels(&self) -> Result<Vec<StreamingChannel>, ProviderError> {
        let xml = self
            .send_digest_request(Method::GET, "/ISAPI/Streaming/channels", None)
            .await?;
        parse_streaming_channels_xml(&xml)
    }

    /// Runs full ISAPI discovery. Distinguishes auth failure from partial endpoint unavailability.
    pub async fn discover_cameras(&self) -> Result<DiscoveryReport, ProviderError> {
        let device_info = self.get_device_info().await?;
        self.discover_cameras_with_info(device_info).await
    }

    /// Runs ISAPI channel/stream discovery using an already-fetched `DeviceInfo`.
    pub async fn discover_cameras_with_info(
        &self,
        device_info: DeviceInfo,
    ) -> Result<DiscoveryReport, ProviderError> {
        self.discover_cameras_with_options(device_info, true).await
    }

    /// Runs ISAPI channel/stream discovery with optional skipping of static `Streaming/channels`
    /// during lightweight background name/status syncs.
    pub async fn discover_cameras_with_options(
        &self,
        device_info: DeviceInfo,
        fetch_streaming_channels: bool,
    ) -> Result<DiscoveryReport, ProviderError> {
        let mut warnings = Vec::new();
        let mut complete = true;

        let model_label = device_info.formatted_model();
        let fw_label = device_info.formatted_firmware();
        if fetch_streaming_channels {
            tracing::info!(
                host = %self.endpoint.host,
                device_name = device_info.device_name.as_deref().unwrap_or("-"),
                model = model_label.as_deref().unwrap_or("-"),
                firmware = fw_label.as_deref().unwrap_or("-"),
                serial = device_info.serial_number.as_deref().unwrap_or("-"),
                "ISAPI device info probed"
            );
        }

        let proxy_channels = match self.get_input_proxy_channels().await {
            Ok(ch) => Some(ch),
            Err(ProviderError::UnsupportedApi(_)) => {
                warnings.push("InputProxy/channels unsupported on this device; falling back to Streaming/channels".to_string());
                None
            }
            Err(ProviderError::Auth) => return Err(ProviderError::Auth),
            Err(ProviderError::Permission) => return Err(ProviderError::Permission),
            Err(err) => {
                complete = false;
                warnings.push(format!("InputProxy/channels failed: {err}"));
                None
            }
        };

        let proxy_status = match self.get_input_proxy_status().await {
            Ok(st) => st,
            Err(ProviderError::UnsupportedApi(_)) => Vec::new(),
            Err(err) => {
                warnings.push(format!("InputProxy/channels/status unavailable: {err}"));
                Vec::new()
            }
        };

        let streaming_channels = if fetch_streaming_channels || proxy_channels.is_none() {
            match self.get_streaming_channels().await {
                Ok(st) => st,
                Err(ProviderError::Auth)
                    if proxy_channels.as_ref().is_none_or(|c| c.is_empty()) =>
                {
                    return Err(ProviderError::Auth);
                }
                Err(ProviderError::Permission)
                    if proxy_channels.as_ref().is_none_or(|c| c.is_empty()) =>
                {
                    return Err(ProviderError::Permission);
                }
                Err(err) => {
                    complete = false;
                    tracing::warn!(
                        host = %self.endpoint.host,
                        model = model_label.as_deref().unwrap_or("-"),
                        firmware = fw_label.as_deref().unwrap_or("-"),
                        error = %err,
                        "Streaming/channels unavailable on this device/firmware; continuing with InputProxy metadata"
                    );
                    warnings.push(format!("Streaming/channels failed: {err}"));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };

        if proxy_channels.is_none() && streaming_channels.is_empty() {
            complete = false;
        }

        let cameras = reconcile_discovery_channels(
            proxy_channels.as_deref().unwrap_or(&[]),
            &proxy_status,
            &streaming_channels,
        );

        Ok(DiscoveryReport {
            device_info,
            cameras,
            complete,
            warnings,
        })
    }

    /// Searches recordings via `POST /ISAPI/ContentMgmt/search` with bounded pagination.
    pub async fn search_recordings(
        &self,
        req: &RecordingSearchRequest,
    ) -> Result<RecordingSearchResult, ProviderError> {
        let page_size = req.page_size.clamp(1, 100);
        let mut position = 0usize;
        let mut pages_fetched = 0usize;
        let mut all_segments = Vec::new();
        let mut total_matches_reported = None;
        let mut truncated = false;

        loop {
            if pages_fetched >= MAX_SEARCH_PAGES {
                truncated = true;
                break;
            }

            let search_id = Uuid::new_v4().to_string();
            let body = build_cm_search_xml(
                &search_id,
                &req.track_id,
                req.start_utc,
                req.end_utc,
                position,
                page_size,
            );
            let xml = self
                .send_digest_request(Method::POST, "/ISAPI/ContentMgmt/search", Some(body))
                .await?;

            let page = parse_cm_search_result_xml(&xml, &self.endpoint.host)?;
            pages_fetched += 1;
            if page.total_matches.is_some() {
                total_matches_reported = page.total_matches;
            }

            let count = page.segments.len();
            all_segments.extend(page.segments);

            let has_more = page
                .response_status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("MORE"));
            if !has_more || count == 0 {
                break;
            }

            position += count;
        }

        let segments = merge_recording_segments(all_segments);
        tracing::info!(
            host = %self.endpoint.host,
            track_id = %req.track_id,
            pages_fetched,
            segments = segments.len(),
            truncated,
            "ISAPI recording search completed"
        );

        Ok(RecordingSearchResult {
            segments,
            pages_fetched,
            total_matches_reported,
            truncated,
        })
    }

    /// Renames a camera across NVR InputProxy channel, video input, and optionally OSD overlay
    /// using read-modify-write (`GET` -> update XML -> `PUT`) to preserve device settings and
    /// skip redundant `PUT` calls when values already match or OSD has no separate name field.
    pub async fn rename_camera(
        &self,
        channel_id: &str,
        new_name: &str,
        update_osd: bool,
    ) -> Result<CameraRenameReport, ProviderError> {
        let ch = channel_id.trim();
        let clean_name = new_name.trim();
        if ch.is_empty() || clean_name.is_empty() {
            return Err(ProviderError::InvalidEndpoint(
                "channel_id and new_name must not be empty".to_string(),
            ));
        }

        let mut warnings = Vec::new();

        // 1. NVR Channel Name: /ISAPI/ContentMgmt/InputProxy/channels/{id}
        let proxy_channel_path = format!("/ISAPI/ContentMgmt/InputProxy/channels/{ch}");
        let input_proxy_channel = self
            .update_xml_name_endpoint(&proxy_channel_path, "name", clean_name, &mut warnings)
            .await?;

        // 2. Video Input Name: /ISAPI/ContentMgmt/InputProxy/channels/{id}/video
        let proxy_video_path = format!("/ISAPI/ContentMgmt/InputProxy/channels/{ch}/video");
        let input_proxy_video = self
            .update_xml_name_endpoint(&proxy_video_path, "name", clean_name, &mut warnings)
            .await?;

        // 3. OSD Configuration:
        // Try /ISAPI/ContentMgmt/InputProxy/channels/{id}/video/overlays when InputProxy is
        // supported; fall back to /ISAPI/System/Video/inputs/channels/{id}/overlays/channelNameOverlay
        // for DVRs / standalone IPCs or when InputProxy overlays is unsupported.
        let osd_overlay = if update_osd {
            let proxy_unsupported =
                matches!(input_proxy_channel, EndpointUpdateStatus::Unsupported)
                    && matches!(input_proxy_video, EndpointUpdateStatus::Unsupported);

            if !proxy_unsupported {
                let proxy_overlay_path =
                    format!("/ISAPI/ContentMgmt/InputProxy/channels/{ch}/video/overlays");
                let status = self
                    .update_osd_overlay_endpoint(&proxy_overlay_path, clean_name, &mut warnings)
                    .await?;
                if matches!(status, EndpointUpdateStatus::Unsupported) {
                    let direct_overlay_path = format!(
                        "/ISAPI/System/Video/inputs/channels/{ch}/overlays/channelNameOverlay"
                    );
                    self.update_osd_overlay_endpoint(
                        &direct_overlay_path,
                        clean_name,
                        &mut warnings,
                    )
                    .await?
                } else {
                    status
                }
            } else {
                let direct_overlay_path =
                    format!("/ISAPI/System/Video/inputs/channels/{ch}/overlays/channelNameOverlay");
                self.update_osd_overlay_endpoint(&direct_overlay_path, clean_name, &mut warnings)
                    .await?
            }
        } else {
            EndpointUpdateStatus::Unchanged
        };

        let report = CameraRenameReport {
            input_proxy_channel,
            input_proxy_video,
            osd_overlay,
            warnings,
        };

        if !report.any_succeeded() {
            if matches!(
                report.input_proxy_channel,
                EndpointUpdateStatus::PermissionDenied
            ) && matches!(
                report.input_proxy_video,
                EndpointUpdateStatus::PermissionDenied | EndpointUpdateStatus::Unsupported
            ) && matches!(
                report.osd_overlay,
                EndpointUpdateStatus::PermissionDenied | EndpointUpdateStatus::Unsupported
            ) {
                return Err(ProviderError::Permission);
            }
            if matches!(
                report.input_proxy_channel,
                EndpointUpdateStatus::Unsupported
            ) && matches!(report.input_proxy_video, EndpointUpdateStatus::Unsupported)
                && matches!(report.osd_overlay, EndpointUpdateStatus::Unsupported)
            {
                return Err(ProviderError::UnsupportedApi(404));
            }
            return Err(ProviderError::Network(if report.warnings.is_empty() {
                "failed to update camera name on device".to_string()
            } else {
                report.warnings.join("; ")
            }));
        }

        tracing::info!(
            host = %self.endpoint.host,
            channel_id = ch,
            proxy_channel = ?report.input_proxy_channel,
            proxy_video = ?report.input_proxy_video,
            osd = ?report.osd_overlay,
            "ISAPI camera rename completed"
        );

        Ok(report)
    }

    async fn update_xml_name_endpoint(
        &self,
        path: &str,
        tag: &str,
        new_name: &str,
        warnings: &mut Vec<String>,
    ) -> Result<EndpointUpdateStatus, ProviderError> {
        let xml = match self.send_digest_request(Method::GET, path, None).await {
            Ok(xml) => xml,
            Err(ProviderError::Auth) => return Err(ProviderError::Auth),
            Err(ProviderError::Permission) => {
                warnings.push(format!("GET {path}: permission denied (HTTP 403)"));
                return Ok(EndpointUpdateStatus::PermissionDenied);
            }
            Err(ProviderError::UnsupportedApi(_)) => return Ok(EndpointUpdateStatus::Unsupported),
            Err(err) => {
                warnings.push(format!("GET {path}: {err}"));
                return Ok(EndpointUpdateStatus::Failed(err.to_string()));
            }
        };

        if let Some(current) = read_xml_tag_text(&xml, tag)?
            && current == new_name
        {
            return Ok(EndpointUpdateStatus::Unchanged);
        }

        let Some(updated_xml) = rewrite_first_xml_tag_text(&xml, tag, new_name)? else {
            warnings.push(format!("{path}: missing <{tag}> element"));
            return Ok(EndpointUpdateStatus::Unsupported);
        };

        match self
            .send_digest_request(Method::PUT, path, Some(updated_xml))
            .await
        {
            Ok(resp) => {
                check_response_status(&resp)?;
                Ok(EndpointUpdateStatus::Updated)
            }
            Err(ProviderError::Auth) => Err(ProviderError::Auth),
            Err(ProviderError::Permission) => {
                warnings.push(format!("PUT {path}: permission denied (HTTP 403)"));
                Ok(EndpointUpdateStatus::PermissionDenied)
            }
            Err(ProviderError::UnsupportedApi(_)) => Ok(EndpointUpdateStatus::Unsupported),
            Err(err) => {
                warnings.push(format!("PUT {path}: {err}"));
                Ok(EndpointUpdateStatus::Failed(err.to_string()))
            }
        }
    }

    async fn update_osd_overlay_endpoint(
        &self,
        path: &str,
        new_name: &str,
        warnings: &mut Vec<String>,
    ) -> Result<EndpointUpdateStatus, ProviderError> {
        let xml = match self.send_digest_request(Method::GET, path, None).await {
            Ok(xml) => xml,
            Err(ProviderError::Auth) => return Err(ProviderError::Auth),
            Err(ProviderError::Permission) => {
                warnings.push(format!("GET {path}: permission denied (HTTP 403)"));
                return Ok(EndpointUpdateStatus::PermissionDenied);
            }
            Err(ProviderError::UnsupportedApi(_)) => return Ok(EndpointUpdateStatus::Unsupported),
            Err(err) => {
                warnings.push(format!("GET {path}: {err}"));
                return Ok(EndpointUpdateStatus::Failed(err.to_string()));
            }
        };

        let Some(updated_xml) = prepare_osd_overlay_xml(&xml, new_name)? else {
            return Ok(EndpointUpdateStatus::Unchanged);
        };

        match self
            .send_digest_request(Method::PUT, path, Some(updated_xml))
            .await
        {
            Ok(resp) => {
                check_response_status(&resp)?;
                Ok(EndpointUpdateStatus::Updated)
            }
            Err(ProviderError::Auth) => Err(ProviderError::Auth),
            Err(ProviderError::Permission) => {
                warnings.push(format!("PUT {path}: permission denied (HTTP 403)"));
                Ok(EndpointUpdateStatus::PermissionDenied)
            }
            Err(ProviderError::UnsupportedApi(_)) => Ok(EndpointUpdateStatus::Unsupported),
            Err(err) => {
                warnings.push(format!("PUT {path}: {err}"));
                Ok(EndpointUpdateStatus::Failed(err.to_string()))
            }
        }
    }

    async fn send_digest_request(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<String, ProviderError> {
        let url = format!("{}{}", self.endpoint.base_url(), path);
        tracing::debug!(method = %method, host = %self.endpoint.host, path, "ISAPI request");

        // Reuse cached Digest challenge + increment nc to avoid an extra 401 round-trip
        // on every subsequent call (especially important for PUT/POST payloads).
        let cached = {
            let mut guard = self
                .cached_auth
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((ref challenge, ref mut nc)) = *guard {
                let current_nc = *nc;
                *nc = nc.saturating_add(1);
                Some((challenge.clone(), current_nc))
            } else {
                None
            }
        };

        let mut initial_req = self.http.request(method.clone(), &url);
        let used_cached = if let Some((ref challenge, nc)) = cached {
            let auth_value =
                challenge.authorize(method.as_str(), path, &self.username, &self.password, nc);
            initial_req = initial_req.header(AUTHORIZATION, auth_value);
            true
        } else {
            false
        };
        if let Some(ref payload) = body {
            initial_req = initial_req
                .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(payload.clone());
        }

        let initial_resp = initial_req.send().await.map_err(classify_reqwest_error)?;

        let final_resp = if initial_resp.status() == StatusCode::UNAUTHORIZED {
            let auth_header = initial_resp
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    if let Ok(mut g) = self.cached_auth.lock() {
                        *g = None;
                    }
                    ProviderError::Auth
                })?;

            let challenge = DigestChallenge::parse(auth_header).map_err(|_| {
                if let Ok(mut g) = self.cached_auth.lock() {
                    *g = None;
                }
                ProviderError::Auth
            })?;

            // If we already tried a cached nonce and the server did NOT mark it stale,
            // only retry when the server issued a fresh nonce.
            if used_cached
                && !challenge.stale
                && cached
                    .as_ref()
                    .is_some_and(|(old, _)| old.nonce == challenge.nonce)
            {
                if let Ok(mut g) = self.cached_auth.lock() {
                    *g = None;
                }
                return Err(ProviderError::Auth);
            }

            let auth_value =
                challenge.authorize(method.as_str(), path, &self.username, &self.password, 1);
            if let Ok(mut guard) = self.cached_auth.lock() {
                *guard = Some((challenge, 2));
            }

            let mut authed_req = self
                .http
                .request(method, &url)
                .header(AUTHORIZATION, auth_value);
            if let Some(payload) = body {
                authed_req = authed_req
                    .header(CONTENT_TYPE, "application/xml; charset=utf-8")
                    .body(payload);
            }

            authed_req.send().await.map_err(classify_reqwest_error)?
        } else {
            initial_resp
        };

        let status = final_resp.status();
        if status != StatusCode::OK {
            tracing::warn!(
                host = %self.endpoint.host,
                path,
                status = %status,
                "ISAPI request returned non-OK HTTP status"
            );
        }
        match status {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(ProviderError::Auth),
            StatusCode::FORBIDDEN => return Err(ProviderError::Permission),
            StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED => {
                return Err(ProviderError::UnsupportedApi(status.as_u16()));
            }
            StatusCode::BAD_REQUEST => {
                if let Ok(bytes) = final_resp.bytes().await
                    && bytes.len() <= MAX_XML_BYTES
                    && let Ok(text) = std::str::from_utf8(&bytes)
                {
                    check_response_status(text)?;
                }
                return Err(ProviderError::HttpStatus(status.as_u16()));
            }
            _ => return Err(ProviderError::HttpStatus(status.as_u16())),
        }

        if let Some(len) = final_resp.content_length()
            && len as usize > MAX_XML_BYTES
        {
            return Err(ProviderError::ResponseTooLarge(len as usize));
        }

        let bytes = final_resp.bytes().await.map_err(classify_reqwest_error)?;
        if bytes.len() > MAX_XML_BYTES {
            return Err(ProviderError::ResponseTooLarge(bytes.len()));
        }

        String::from_utf8(bytes.to_vec())
            .map_err(|e| ProviderError::XmlParse(format!("invalid UTF-8 response: {e}")))
    }
}

fn classify_reqwest_error(err: reqwest::Error) -> ProviderError {
    if err.is_timeout() {
        return ProviderError::Timeout;
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("ssl")
        || lower.contains("rustls")
    {
        return ProviderError::Tls(msg);
    }
    ProviderError::Network(msg)
}

pub fn build_cm_search_xml(
    search_id: &str,
    track_id: &str,
    start_utc: DateTime<Utc>,
    end_utc: DateTime<Utc>,
    position: usize,
    max_results: usize,
) -> String {
    let start_str = start_utc.format("%Y-%m-%dT%H:%M:%SZ");
    let end_str = end_utc.format("%Y-%m-%dT%H:%M:%SZ");
    let max_results = max_results.clamp(1, DEFAULT_PAGE_SIZE * 2);

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<CMSearchDescription>
  <searchID>{search_id}</searchID>
  <trackIDList>
    <trackID>{track_id}</trackID>
  </trackIDList>
  <timeSpanList>
    <timeSpan>
      <startTime>{start_str}</startTime>
      <endTime>{end_str}</endTime>
    </timeSpan>
  </timeSpanList>
  <maxResults>{max_results}</maxResults>
  <searchResultPosition>{position}</searchResultPosition>
</CMSearchDescription>"#
    )
}

fn ensure_safe_xml(xml: &str) -> Result<(), ProviderError> {
    if xml.len() > MAX_XML_BYTES {
        return Err(ProviderError::ResponseTooLarge(xml.len()));
    }
    Ok(())
}

pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn parse_response_status_xml(xml: &str) -> Result<Option<IsapiResponseStatus>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut in_status = false;
    let mut current_tag = String::new();
    let mut status_code: Option<u32> = None;
    let mut status_string: Option<String> = None;
    let mut sub_status_code: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "ResponseStatus" {
                    in_status = true;
                } else if in_status {
                    current_tag = tag;
                }
            }
            Ok(Event::Text(e)) if in_status => {
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                match current_tag.as_str() {
                    "statusCode" => status_code = text.parse::<u32>().ok(),
                    "statusString" => status_string = Some(text),
                    "subStatusCode" => sub_status_code = Some(text),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "ResponseStatus" {
                    break;
                }
                current_tag.clear();
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    if !in_status {
        return Ok(None);
    }

    Ok(Some(IsapiResponseStatus {
        status_code: status_code.unwrap_or(1),
        status_string: status_string.unwrap_or_else(|| "OK".to_string()),
        sub_status_code,
    }))
}

pub fn check_response_status(xml: &str) -> Result<(), ProviderError> {
    if let Some(status) = parse_response_status_xml(xml)?
        && status.status_code != 1
    {
        return Err(ProviderError::IsapiRejected {
            status_code: status.status_code,
            status_string: status.status_string,
            sub_status_code: status.sub_status_code,
        });
    }
    Ok(())
}

pub fn read_xml_tag_text(xml: &str, target_tag: &str) -> Result<Option<String>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut depth = 0usize;
    let mut capturing = false;
    let mut buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if !capturing && tag == target_tag {
                    capturing = true;
                    depth = 1;
                } else if capturing {
                    depth += 1;
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if !capturing && tag == target_tag {
                    return Ok(Some(String::new()));
                }
            }
            Ok(Event::Text(e)) if capturing && depth == 1 => {
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                buf.push_str(&text);
            }
            Ok(Event::End(_)) if capturing => {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(buf.trim().to_string()));
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(None)
}

pub fn rewrite_first_xml_tag_text(
    xml: &str,
    target_tag: &str,
    new_value: &str,
) -> Result<Option<String>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Vec::with_capacity(xml.len() + 64));

    let mut replaced = false;
    let mut skipping_inner = false;
    let mut skip_depth = 0usize;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if skipping_inner {
                    skip_depth += 1;
                } else if !replaced && tag == target_tag {
                    let owned = e.into_owned();
                    writer
                        .write_event(Event::Start(owned))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    writer
                        .write_event(Event::Text(BytesText::from_escaped(escape_xml(new_value))))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    skipping_inner = true;
                    skip_depth = 1;
                    replaced = true;
                } else {
                    writer
                        .write_event(Event::Start(e.into_owned()))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if skipping_inner {
                    continue;
                } else if !replaced && tag == target_tag {
                    let owned = e.into_owned();
                    let name_str = String::from_utf8_lossy(owned.name().as_ref()).to_string();
                    writer
                        .write_event(Event::Start(owned))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    writer
                        .write_event(Event::Text(BytesText::from_escaped(escape_xml(new_value))))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    writer
                        .write_event(Event::End(BytesEnd::new(name_str)))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    replaced = true;
                } else {
                    writer
                        .write_event(Event::Empty(e.into_owned()))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                }
            }
            Ok(Event::End(e)) => {
                if skipping_inner {
                    skip_depth -= 1;
                    if skip_depth == 0 {
                        skipping_inner = false;
                        writer
                            .write_event(Event::End(e.into_owned()))
                            .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                    }
                } else {
                    writer
                        .write_event(Event::End(e.into_owned()))
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Ok(ev) => {
                if !skipping_inner {
                    writer
                        .write_event(ev.into_owned())
                        .map_err(|err| ProviderError::XmlParse(err.to_string()))?;
                }
            }
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
        }
    }

    if !replaced {
        return Ok(None);
    }

    String::from_utf8(writer.into_inner())
        .map(Some)
        .map_err(|err| ProviderError::XmlParse(err.to_string()))
}

/// Prepares an OSD overlay XML payload for `PUT`.
/// Returns `Ok(None)` when no `PUT` is needed (e.g., `channelNameOverlay` only controls
/// visibility/position without a name tag and is already enabled, or all fields already match).
pub fn prepare_osd_overlay_xml(xml: &str, new_name: &str) -> Result<Option<String>, ProviderError> {
    let mut current_xml = xml.to_string();
    let mut changed = false;

    for tag in ["channelName", "name"] {
        if let Some(existing) = read_xml_tag_text(&current_xml, tag)? {
            if existing != new_name
                && let Some(updated) = rewrite_first_xml_tag_text(&current_xml, tag, new_name)?
            {
                current_xml = updated;
                changed = true;
            }
            break;
        }
    }

    if let Some(enabled) = read_xml_tag_text(&current_xml, "enabled")?
        && enabled.eq_ignore_ascii_case("false")
        && let Some(updated) = rewrite_first_xml_tag_text(&current_xml, "enabled", "true")?
    {
        current_xml = updated;
        changed = true;
    }

    Ok(changed.then_some(current_xml))
}

pub fn parse_device_info_xml(xml: &str) -> Result<DeviceInfo, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut info = DeviceInfo {
        device_name: None,
        device_type: None,
        model: None,
        serial_number: None,
        firmware_version: None,
        firmware_released_date: None,
        mac_address: None,
    };
    let mut current_tag = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                current_tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                match current_tag.as_str() {
                    "deviceName" => info.device_name = Some(text),
                    "deviceType" => info.device_type = Some(text),
                    "model" => info.model = Some(text),
                    "serialNumber" => info.serial_number = Some(text),
                    "firmwareVersion" => info.firmware_version = Some(text),
                    "firmwareReleasedDate" => info.firmware_released_date = Some(text),
                    "macAddress" => info.mac_address = Some(text),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => current_tag.clear(),
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(info)
}

pub fn parse_input_proxy_channels_xml(xml: &str) -> Result<Vec<InputProxyChannel>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut channels = Vec::new();
    let mut current: Option<InputProxyChannel> = None;
    let mut current_tag = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "InputProxyChannel" {
                    current = Some(InputProxyChannel {
                        id: String::new(),
                        name: String::new(),
                        enabled: None,
                        source_ip: None,
                        manage_port: None,
                        proxy_protocol: None,
                    });
                }
                current_tag = tag;
            }
            Ok(Event::Text(e)) => {
                let Some(ref mut ch) = current else { continue };
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                match current_tag.as_str() {
                    "id" if ch.id.is_empty() => ch.id = text,
                    "name" => ch.name = text,
                    "enabled" => ch.enabled = parse_xml_bool(&text),
                    "ipAddress" => ch.source_ip = Some(text),
                    "managePortNo" => ch.manage_port = text.parse().ok(),
                    "proxyProtocol" => ch.proxy_protocol = Some(text),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "InputProxyChannel"
                    && let Some(mut ch) = current.take()
                    && !ch.id.is_empty()
                {
                    if ch.name.is_empty() {
                        ch.name = format!("Channel {}", ch.id);
                    }
                    channels.push(ch);
                }
                current_tag.clear();
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(channels)
}

pub fn parse_input_proxy_status_xml(xml: &str) -> Result<Vec<InputProxyStatus>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut statuses = Vec::new();
    let mut current: Option<InputProxyStatus> = None;
    let mut current_tag = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "InputProxyChannelStatus" {
                    current = Some(InputProxyStatus {
                        id: String::new(),
                        online: false,
                    });
                }
                current_tag = tag;
            }
            Ok(Event::Text(e)) => {
                let Some(ref mut st) = current else { continue };
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                match current_tag.as_str() {
                    "id" if st.id.is_empty() => st.id = text,
                    "online" => st.online = parse_xml_bool(&text).unwrap_or(false),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "InputProxyChannelStatus"
                    && let Some(st) = current.take()
                    && !st.id.is_empty()
                {
                    statuses.push(st);
                }
                current_tag.clear();
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(statuses)
}

pub fn parse_streaming_channels_xml(xml: &str) -> Result<Vec<StreamingChannel>, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut channels = Vec::new();
    let mut current: Option<StreamingChannel> = None;
    let mut current_tag = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "StreamingChannel" {
                    current = Some(StreamingChannel {
                        id: String::new(),
                        channel_name: None,
                        enabled: None,
                        video_codec: None,
                        width: None,
                        height: None,
                        max_fps: None,
                        constant_bitrate_kbps: None,
                    });
                }
                current_tag = tag;
            }
            Ok(Event::Text(e)) => {
                let Some(ref mut ch) = current else { continue };
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                match current_tag.as_str() {
                    "id" if ch.id.is_empty() => ch.id = text,
                    "channelName" => ch.channel_name = Some(text),
                    "enabled" => ch.enabled = parse_xml_bool(&text),
                    "videoCodecType" => ch.video_codec = Some(text),
                    "videoResolutionWidth" => ch.width = text.parse().ok(),
                    "videoResolutionHeight" => ch.height = text.parse().ok(),
                    "maxFrameRate" => ch.max_fps = text.parse().ok(),
                    "constantBitRate" => ch.constant_bitrate_kbps = text.parse().ok(),
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "StreamingChannel"
                    && let Some(ch) = current.take()
                    && !ch.id.is_empty()
                {
                    channels.push(ch);
                }
                current_tag.clear();
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(channels)
}

#[derive(Debug)]
struct CmSearchPage {
    response_status: Option<String>,
    total_matches: Option<usize>,
    segments: Vec<RecordingSegment>,
}

fn parse_cm_search_result_xml(
    xml: &str,
    expected_host: &str,
) -> Result<CmSearchPage, ProviderError> {
    ensure_safe_xml(xml)?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut page = CmSearchPage {
        response_status: None,
        total_matches: None,
        segments: Vec::new(),
    };

    let mut in_item = false;
    let mut track_id = String::new();
    let mut start_raw = String::new();
    let mut end_raw = String::new();
    let mut playback_uri: Option<String> = None;
    let mut current_tag = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "searchMatchItem" {
                    in_item = true;
                    track_id.clear();
                    start_raw.clear();
                    end_raw.clear();
                    playback_uri = None;
                }
                current_tag = tag;
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .unescape()
                    .map_err(|err| ProviderError::XmlParse(err.to_string()))?
                    .trim()
                    .to_string();
                if text.is_empty() {
                    continue;
                }
                if in_item {
                    match current_tag.as_str() {
                        "trackID" => track_id = text,
                        "startTime" => start_raw = text,
                        "endTime" => end_raw = text,
                        "playbackURI" => playback_uri = Some(text),
                        _ => {}
                    }
                } else {
                    match current_tag.as_str() {
                        "responseStatusStrg" => page.response_status = Some(text),
                        "numOfMatches" => page.total_matches = text.parse().ok(),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if tag == "searchMatchItem" && in_item {
                    in_item = false;
                    if !start_raw.is_empty() && !end_raw.is_empty() {
                        let start_utc = parse_isapi_timestamp(&start_raw)?;
                        let end_utc = parse_isapi_timestamp(&end_raw)?;
                        if end_utc > start_utc {
                            let validated_uri = match playback_uri.take() {
                                Some(uri) => Some(validate_playback_uri(&uri, expected_host)?),
                                None => None,
                            };
                            page.segments.push(RecordingSegment {
                                track_id: std::mem::take(&mut track_id),
                                start_utc,
                                end_utc,
                                playback_uri: validated_uri,
                            });
                        }
                    }
                }
                current_tag.clear();
            }
            Ok(Event::DocType(_)) => {
                return Err(ProviderError::XmlParse("DOCTYPE not allowed".to_string()));
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(ProviderError::XmlParse(err.to_string())),
            _ => {}
        }
    }

    Ok(page)
}

/// Validates that a `playbackURI` returned by ISAPI uses `rtsp`/`rtsps` and points to the configured NVR host.
pub fn validate_playback_uri(uri: &str, expected_host: &str) -> Result<String, ProviderError> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("rtsp://")
        .or_else(|| trimmed.strip_prefix("rtsps://"))
        .ok_or_else(|| {
            ProviderError::InvalidPlaybackUri("scheme must be rtsp:// or rtsps://".to_string())
        })?;

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };

    if !host.eq_ignore_ascii_case(expected_host.trim()) {
        return Err(ProviderError::InvalidPlaybackUri(format!(
            "host '{host}' does not match configured device '{expected_host}'"
        )));
    }

    Ok(trimmed.to_string())
}

fn parse_isapi_timestamp(raw: &str) -> Result<DateTime<Utc>, ProviderError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ProviderError::XmlParse(format!("invalid timestamp '{raw}': {e}")))
}

fn parse_xml_bool(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("true") || raw == "1" {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") || raw == "0" {
        Some(false)
    } else {
        None
    }
}

/// Combines `InputProxy`, `InputProxyStatus`, and `StreamingChannel` responses without assuming `101/102`.
pub fn reconcile_discovery_channels(
    proxy_channels: &[InputProxyChannel],
    proxy_statuses: &[InputProxyStatus],
    streaming_channels: &[StreamingChannel],
) -> Vec<DiscoveredCamera> {
    let status_by_id: HashMap<&str, bool> = proxy_statuses
        .iter()
        .map(|s| (s.id.as_str(), s.online))
        .collect();

    // Group streaming channels by base channel ID (e.g., "101" -> "1", "102" -> "1"; or "1" -> "1").
    let mut streams_by_channel: BTreeMap<String, Vec<&StreamingChannel>> = BTreeMap::new();
    for stream in streaming_channels {
        let ch_id = derive_channel_id_from_stream(&stream.id);
        streams_by_channel.entry(ch_id).or_default().push(stream);
    }

    let mut out = Vec::new();
    if !proxy_channels.is_empty() {
        for proxy in proxy_channels {
            let related = streams_by_channel
                .get(&proxy.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let pair = pick_stream_pair(related);
            out.push(DiscoveredCamera {
                channel_id: proxy.id.clone(),
                name: proxy.name.clone(),
                main_stream_id: pair.main_stream_id,
                sub_stream_id: pair.sub_stream_id,
                online: status_by_id.get(proxy.id.as_str()).copied(),
                codec: pair.codec,
                resolution: pair.resolution,
            });
        }
        return out;
    }

    // Fallback for DVRs / IPCs without InputProxy: group from Streaming/channels.
    for (ch_id, related) in streams_by_channel {
        let pair = pick_stream_pair(&related);
        let name = related
            .iter()
            .find_map(|s| s.channel_name.clone())
            .unwrap_or_else(|| format!("Channel {ch_id}"));
        out.push(DiscoveredCamera {
            channel_id: ch_id.clone(),
            name,
            main_stream_id: pair.main_stream_id,
            sub_stream_id: pair.sub_stream_id,
            online: status_by_id.get(ch_id.as_str()).copied(),
            codec: pair.codec,
            resolution: pair.resolution,
        });
    }

    out
}

fn derive_channel_id_from_stream(stream_id: &str) -> String {
    if let Ok(num) = stream_id.parse::<u64>()
        && num >= 100
    {
        return (num / 100).to_string();
    }
    stream_id.to_string()
}

struct StreamPair {
    main_stream_id: Option<String>,
    sub_stream_id: Option<String>,
    codec: Option<String>,
    resolution: Option<(u32, u32)>,
}

fn pick_stream_pair(streams: &[&StreamingChannel]) -> StreamPair {
    if streams.is_empty() {
        return StreamPair {
            main_stream_id: None,
            sub_stream_id: None,
            codec: None,
            resolution: None,
        };
    }
    let mut sorted: Vec<&StreamingChannel> = streams.to_vec();
    sorted.sort_by_key(|s| s.id.parse::<u64>().unwrap_or(u64::MAX));

    let main = sorted
        .iter()
        .copied()
        .find(|s| s.id.ends_with("01"))
        .or_else(|| sorted.first().copied());
    let sub = sorted
        .iter()
        .copied()
        .find(|s| s.id.ends_with("02"))
        .or_else(|| sorted.get(1).copied());

    let codec = main.and_then(|m| m.video_codec.clone());
    let resolution = main.and_then(|m| m.width.zip(m.height));

    StreamPair {
        main_stream_id: main.map(|m| m.id.clone()),
        sub_stream_id: sub.map(|s| s.id.clone()),
        codec,
        resolution,
    }
}

pub fn merge_recording_segments(mut segments: Vec<RecordingSegment>) -> Vec<RecordingSegment> {
    if segments.is_empty() {
        return segments;
    }
    segments.sort_by_key(|s| (s.start_utc, s.end_utc));

    let mut merged: Vec<RecordingSegment> = Vec::with_capacity(segments.len());
    for seg in segments {
        if let Some(last) = merged.last_mut()
            && last.track_id == seg.track_id
            && seg.start_utc <= last.end_utc
        {
            if seg.end_utc > last.end_utc {
                last.end_utc = seg.end_utc;
            }
            if last.playback_uri.is_none() {
                last.playback_uri = seg.playback_uri;
            }
            continue;
        }
        merged.push(seg);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_info_and_rejects_doctype() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DeviceInfo version="2.0" xmlns="http://www.hikvision.com/ver20/XMLSchema">
  <deviceName>NVR-Office</deviceName>
  <model>DS-7616NI-K2</model>
  <serialNumber>DS-7616NI-K21620200101CCRR123456789</serialNumber>
  <firmwareVersion>V4.30.085</firmwareVersion>
  <macAddress>aa:bb:cc:dd:ee:ff</macAddress>
</DeviceInfo>"#;

        let info = parse_device_info_xml(xml).expect("parse deviceInfo");
        assert_eq!(info.device_name.as_deref(), Some("NVR-Office"));
        assert_eq!(info.model.as_deref(), Some("DS-7616NI-K2"));
        assert_eq!(info.firmware_version.as_deref(), Some("V4.30.085"));

        let xxe = r#"<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><DeviceInfo/>"#;
        assert!(matches!(
            parse_device_info_xml(xxe),
            Err(ProviderError::XmlParse(_))
        ));
    }

    #[test]
    fn reconciles_input_proxy_and_streaming_channels() {
        let proxy_xml = r#"<InputProxyChannelList>
  <InputProxyChannel><id>1</id><name>Front Gate</name><enabled>true</enabled></InputProxyChannel>
  <InputProxyChannel><id>5</id><name>Warehouse</name><enabled>true</enabled></InputProxyChannel>
</InputProxyChannelList>"#;
        let status_xml = r#"<InputProxyChannelStatusList>
  <InputProxyChannelStatus><id>1</id><online>true</online></InputProxyChannelStatus>
  <InputProxyChannelStatus><id>5</id><online>false</online></InputProxyChannelStatus>
</InputProxyChannelStatusList>"#;
        let streaming_xml = r#"<StreamingChannelList>
  <StreamingChannel><id>101</id><videoCodecType>H.265</videoCodecType><videoResolutionWidth>2560</videoResolutionWidth><videoResolutionHeight>1440</videoResolutionHeight></StreamingChannel>
  <StreamingChannel><id>102</id><videoCodecType>H.264</videoCodecType></StreamingChannel>
  <StreamingChannel><id>501</id><videoCodecType>H.264</videoCodecType></StreamingChannel>
</StreamingChannelList>"#;

        let proxies = parse_input_proxy_channels_xml(proxy_xml).expect("proxy");
        let statuses = parse_input_proxy_status_xml(status_xml).expect("status");
        let streams = parse_streaming_channels_xml(streaming_xml).expect("streaming");

        let cams = reconcile_discovery_channels(&proxies, &statuses, &streams);
        assert_eq!(cams.len(), 2);
        assert_eq!(cams[0].channel_id, "1");
        assert_eq!(cams[0].main_stream_id.as_deref(), Some("101"));
        assert_eq!(cams[0].sub_stream_id.as_deref(), Some("102"));
        assert_eq!(cams[0].online, Some(true));
        assert_eq!(cams[0].resolution, Some((2560, 1440)));

        assert_eq!(cams[1].channel_id, "5");
        assert_eq!(cams[1].main_stream_id.as_deref(), Some("501"));
        assert_eq!(cams[1].sub_stream_id, None);
        assert_eq!(cams[1].online, Some(false));
    }

    #[test]
    fn parses_cm_search_result_and_validates_playback_uri_host() {
        let xml = r#"<CMSearchResult>
  <responseStatusStrg>MORE</responseStatusStrg>
  <numOfMatches>2</numOfMatches>
  <matchList>
    <searchMatchItem>
      <trackID>101</trackID>
      <timeSpan>
        <startTime>2026-12-07T08:00:00Z</startTime>
        <endTime>2026-12-07T08:30:00Z</endTime>
      </timeSpan>
      <mediaSegmentDescriptor>
        <playbackURI>rtsp://192.168.1.64:554/Streaming/tracks/101?starttime=20261207T080000Z&amp;endtime=20261207T083000Z</playbackURI>
      </mediaSegmentDescriptor>
    </searchMatchItem>
  </matchList>
</CMSearchResult>"#;

        let page = parse_cm_search_result_xml(xml, "192.168.1.64").expect("parse search");
        assert_eq!(page.response_status.as_deref(), Some("MORE"));
        assert_eq!(page.total_matches, Some(2));
        assert_eq!(page.segments.len(), 1);

        let err = validate_playback_uri(
            "rtsp://evil.example.com:554/Streaming/tracks/101",
            "192.168.1.64",
        )
        .expect_err("must reject mismatched host");
        assert!(matches!(err, ProviderError::InvalidPlaybackUri(_)));
    }

    #[test]
    fn rewrites_xml_tag_and_prepares_osd_overlay_only_when_needed() {
        let proxy_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<InputProxyChannel version="2.0" xmlns="http://www.isapi.org/ver20/XMLSchema">
  <id>1</id>
  <name>Camera 01</name>
</InputProxyChannel>"#;
        let updated = rewrite_first_xml_tag_text(proxy_xml, "name", "CN01 - Cong & chinh")
            .expect("rewrite")
            .expect("tag exists");
        assert!(updated.contains("<name>CN01 - Cong &amp; chinh</name>"));
        assert!(updated.contains("<id>1</id>"));

        // Firmware where channelNameOverlay has no name field and is already enabled -> no PUT needed.
        let overlay_no_name = r#"<VideoOverlay><channelNameOverlay><enabled>true</enabled><positionX>576</positionX></channelNameOverlay></VideoOverlay>"#;
        assert_eq!(
            prepare_osd_overlay_xml(overlay_no_name, "CN01 - Cong chinh").expect("osd"),
            None
        );

        // Firmware where channelNameOverlay has <channelName> and is disabled -> updates both.
        let overlay_with_name = r#"<channelNameOverlay><enabled>false</enabled><channelName>IPC Camera</channelName></channelNameOverlay>"#;
        let updated_osd = prepare_osd_overlay_xml(overlay_with_name, "CN01 - Cong chinh")
            .expect("osd")
            .expect("should update");
        assert!(updated_osd.contains("<enabled>true</enabled>"));
        assert!(updated_osd.contains("<channelName>CN01 - Cong chinh</channelName>"));

        let err_xml = r#"<ResponseStatus><statusCode>4</statusCode><statusString>Invalid Operation</statusString><subStatusCode>badParameters</subStatusCode></ResponseStatus>"#;
        let err = check_response_status(err_xml).expect_err("must reject statusCode 4");
        assert!(matches!(
            err,
            ProviderError::IsapiRejected { status_code: 4, .. }
        ));
    }
}
