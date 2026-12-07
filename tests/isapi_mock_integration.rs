//! Integration tests for `IsapiClient` against a local loopback mock HTTP Digest server.

use chrono::{TimeZone, Utc};
use hikview::providers::isapi::{
    IsapiClient, IsapiEndpoint, IsapiScheme, ProviderError, RecordingSearchRequest,
};
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_isapi_server(
    expected_user: &'static str,
    allow_auth: bool,
) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();

    let handle = tokio::spawn(async move {
        // Serve up to 16 sequential/concurrent requests for the test.
        for _ in 0..16 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let _method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");

                let has_auth = req
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("authorization: digest "));

                if !has_auth || !allow_auth {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest qop=\"auth\", realm=\"HikTest\", nonce=\"abc123\", stale=\"FALSE\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                let valid_user = req.contains(&format!("username=\"{expected_user}\""));
                if !valid_user {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                let body = match path {
                    "/ISAPI/System/deviceInfo" => {
                        r#"<DeviceInfo><deviceName>MockNVR</deviceName><model>DS-7608NI</model><serialNumber>SN001</serialNumber><firmwareVersion>V4.0</firmwareVersion></DeviceInfo>"#
                    }
                    "/ISAPI/ContentMgmt/InputProxy/channels" => {
                        r#"<InputProxyChannelList><InputProxyChannel><id>1</id><name>Entrance</name><enabled>true</enabled></InputProxyChannel></InputProxyChannelList>"#
                    }
                    "/ISAPI/ContentMgmt/InputProxy/channels/status" => {
                        r#"<InputProxyChannelStatusList><InputProxyChannelStatus><id>1</id><online>true</online></InputProxyChannelStatus></InputProxyChannelStatusList>"#
                    }
                    "/ISAPI/Streaming/channels" => {
                        r#"<StreamingChannelList><StreamingChannel><id>101</id><videoCodecType>H.265</videoCodecType></StreamingChannel><StreamingChannel><id>102</id><videoCodecType>H.264</videoCodecType></StreamingChannel></StreamingChannelList>"#
                    }
                    "/ISAPI/ContentMgmt/search" => {
                        if req.contains("<searchResultPosition>0</searchResultPosition>") {
                            r#"<CMSearchResult><responseStatusStrg>MORE</responseStatusStrg><numOfMatches>2</numOfMatches><matchList><searchMatchItem><trackID>101</trackID><timeSpan><startTime>2026-12-07T08:00:00Z</startTime><endTime>2026-12-07T08:15:00Z</endTime></timeSpan><mediaSegmentDescriptor><playbackURI>rtsp://127.0.0.1:554/Streaming/tracks/101</playbackURI></mediaSegmentDescriptor></searchMatchItem></matchList></CMSearchResult>"#
                        } else {
                            r#"<CMSearchResult><responseStatusStrg>OK</responseStatusStrg><numOfMatches>2</numOfMatches><matchList><searchMatchItem><trackID>101</trackID><timeSpan><startTime>2026-12-07T08:15:00Z</startTime><endTime>2026-12-07T08:30:00Z</endTime></timeSpan><mediaSegmentDescriptor><playbackURI>rtsp://127.0.0.1:554/Streaming/tracks/101</playbackURI></mediaSegmentDescriptor></searchMatchItem></matchList></CMSearchResult>"#
                        }
                    }
                    _ => "",
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (port, handle)
}

#[tokio::test]
async fn isapi_client_discovers_and_paginates_over_http_digest() {
    let (port, handle) = spawn_mock_isapi_server("admin", true).await;
    let endpoint = IsapiEndpoint::new(IsapiScheme::Http, "127.0.0.1", port).expect("endpoint");
    let client = IsapiClient::new(endpoint, "admin", SecretString::from("pass".to_string()))
        .expect("client");

    let report = client.discover_cameras().await.expect("discover");
    assert!(report.complete);
    assert_eq!(report.device_info.model.as_deref(), Some("DS-7608NI"));
    assert_eq!(report.cameras.len(), 1);
    assert_eq!(report.cameras[0].main_stream_id.as_deref(), Some("101"));
    assert_eq!(report.cameras[0].sub_stream_id.as_deref(), Some("102"));

    let search = client
        .search_recordings(&RecordingSearchRequest {
            track_id: "101".to_string(),
            start_utc: Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap(),
            end_utc: Utc.with_ymd_and_hms(2026, 12, 7, 23, 59, 59).unwrap(),
            page_size: 1,
        })
        .await
        .expect("search");

    assert_eq!(search.pages_fetched, 2);
    // Adjacent 08:00-08:15 and 08:15-08:30 merge into 1 continuous segment
    assert_eq!(search.segments.len(), 1);
    assert_eq!(
        search.segments[0].end_utc,
        Utc.with_ymd_and_hms(2026, 12, 7, 8, 30, 0).unwrap()
    );

    handle.abort();
}

#[tokio::test]
async fn isapi_client_returns_auth_error_on_401_failure() {
    let (port, handle) = spawn_mock_isapi_server("admin", false).await;
    let endpoint = IsapiEndpoint::new(IsapiScheme::Http, "127.0.0.1", port).expect("endpoint");
    let client = IsapiClient::new(endpoint, "admin", SecretString::from("wrong".to_string()))
        .expect("client");

    let err = client.get_device_info().await.expect_err("must fail auth");
    assert!(matches!(err, ProviderError::Auth));
    handle.abort();
}
