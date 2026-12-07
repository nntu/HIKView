//! G0 Technical POC: ISAPI HTTP Digest Discovery & Recording Search.
//!
//! Credentials are read interactively from stdin (never passed via CLI flags).

use std::io::{self, Write};

use chrono::{Duration, Utc};
use hikview::providers::isapi::{IsapiClient, IsapiEndpoint, IsapiScheme, RecordingSearchRequest};
use secrecy::SecretString;

fn prompt(label: &str, default: &str) -> io::Result<String> {
    if default.is_empty() {
        print!("{label}: ");
    } else {
        print!("{label} [{default}]: ");
    }
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scheme_raw = prompt("Scheme (http/https)", "http")?;
    let scheme = if scheme_raw.eq_ignore_ascii_case("https") {
        IsapiScheme::Https
    } else {
        IsapiScheme::Http
    };
    let host = prompt("NVR Host / IP", "192.168.1.64")?;
    let port: u16 = prompt("HTTP Port", "80")?.parse()?;
    let username = prompt("Username", "admin")?;
    let password = SecretString::from(prompt("Password", "")?);

    let endpoint = IsapiEndpoint::new(scheme, host, port)?;
    let client = IsapiClient::new(endpoint, username, password)?;

    println!("Probing ISAPI discovery...");
    let report = client.discover_cameras().await?;
    println!("DeviceInfo: {:?}", report.device_info);
    println!(
        "Discovered {} camera(s) (complete={}):",
        report.cameras.len(),
        report.complete
    );
    for cam in &report.cameras {
        println!(
            "  ch={} name='{}' main={:?} sub={:?} online={:?}",
            cam.channel_id, cam.name, cam.main_stream_id, cam.sub_stream_id, cam.online
        );
    }
    for warn in &report.warnings {
        println!("  [WARN] {warn}");
    }

    if let Some(first) = report.cameras.first() {
        let track_id = first
            .main_stream_id
            .clone()
            .unwrap_or_else(|| format!("{}01", first.channel_id));
        let end_utc = Utc::now();
        let start_utc = end_utc - Duration::hours(24);
        println!("Searching last 24h recordings for track {track_id}...");
        let search = client
            .search_recordings(&RecordingSearchRequest {
                track_id,
                start_utc,
                end_utc,
                page_size: 50,
            })
            .await?;
        println!(
            "Found {} merged segment(s) across {} page(s) (truncated={})",
            search.segments.len(),
            search.pages_fetched,
            search.truncated
        );
        for seg in search.segments.iter().take(10) {
            println!("  {} -> {}", seg.start_utc, seg.end_utc);
        }
    }

    Ok(())
}
