//! Integration tests for `IsapiClient` against a local loopback mock HTTP Digest server.

use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use hikview::providers::isapi::{
    EndpointUpdateStatus, IsapiClient, IsapiEndpoint, IsapiScheme, ProviderError,
    RecordingSearchRequest,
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

async fn spawn_mock_rename_server() -> (
    u16,
    Arc<Mutex<Vec<(String, String, String)>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let recorded = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let recorded_clone = Arc::clone(&recorded);

    let handle = tokio::spawn(async move {
        for _ in 0..32 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&recorded_clone);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16384];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET").to_string();
                let path = parts.next().unwrap_or("/").to_string();

                let has_auth = req
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("authorization: digest "));
                if !has_auth {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest qop=\"auth\", realm=\"HikTest\", nonce=\"abc123\", stale=\"FALSE\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }

                let req_body = req
                    .split_once("\r\n\r\n")
                    .map(|(_, b)| b.to_string())
                    .unwrap_or_default();

                if method == "PUT" {
                    rec.lock().expect("lock").push((
                        method.clone(),
                        path.clone(),
                        req_body.clone(),
                    ));
                }

                let (status_line, body) = match (method.as_str(), path.as_str()) {
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/1") => (
                        "HTTP/1.1 200 OK",
                        r#"<InputProxyChannel><id>1</id><name>Camera 01</name></InputProxyChannel>"#,
                    ),
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/1/video") => (
                        "HTTP/1.1 200 OK",
                        r#"<InputProxyChannelVideo><id>1</id><name>IPC Camera</name></InputProxyChannelVideo>"#,
                    ),
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/1/video/overlays") => (
                        "HTTP/1.1 200 OK",
                        r#"<VideoOverlay><channelNameOverlay><enabled>true</enabled><positionX>576</positionX></channelNameOverlay></VideoOverlay>"#,
                    ),
                    ("PUT", "/ISAPI/ContentMgmt/InputProxy/channels/1")
                    | ("PUT", "/ISAPI/ContentMgmt/InputProxy/channels/1/video") => (
                        "HTTP/1.1 200 OK",
                        r#"<ResponseStatus><statusCode>1</statusCode><statusString>OK</statusString></ResponseStatus>"#,
                    ),
                    // Channel 2 simulates a DVR/IPC without InputProxy, falling back to System/Video/inputs.
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/2")
                    | ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/2/video") => {
                        ("HTTP/1.1 404 Not Found", "")
                    }
                    (
                        "GET",
                        "/ISAPI/System/Video/inputs/channels/2/overlays/channelNameOverlay",
                    ) => (
                        "HTTP/1.1 200 OK",
                        r#"<channelNameOverlay><enabled>false</enabled><channelName>IPC Camera</channelName></channelNameOverlay>"#,
                    ),
                    (
                        "PUT",
                        "/ISAPI/System/Video/inputs/channels/2/overlays/channelNameOverlay",
                    ) => (
                        "HTTP/1.1 200 OK",
                        r#"<ResponseStatus><statusCode>1</statusCode><statusString>OK</statusString></ResponseStatus>"#,
                    ),
                    // Channel 3 simulates NVR where InputProxy/channels/3 succeeds, /video returns 403,
                    // and /video/overlays succeeds.
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/3") => (
                        "HTTP/1.1 200 OK",
                        r#"<InputProxyChannel><id>3</id><name>Camera 03</name></InputProxyChannel>"#,
                    ),
                    ("PUT", "/ISAPI/ContentMgmt/InputProxy/channels/3") => (
                        "HTTP/1.1 200 OK",
                        r#"<ResponseStatus><statusCode>1</statusCode><statusString>OK</statusString></ResponseStatus>"#,
                    ),
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/3/video") => {
                        ("HTTP/1.1 403 Forbidden", "")
                    }
                    ("GET", "/ISAPI/ContentMgmt/InputProxy/channels/3/video/overlays") => (
                        "HTTP/1.1 200 OK",
                        r#"<VideoOverlay><channelNameOverlay><enabled>true</enabled><channelName>Camera 03</channelName></channelNameOverlay></VideoOverlay>"#,
                    ),
                    ("PUT", "/ISAPI/ContentMgmt/InputProxy/channels/3/video/overlays") => (
                        "HTTP/1.1 200 OK",
                        r#"<ResponseStatus><statusCode>1</statusCode><statusString>OK</statusString></ResponseStatus>"#,
                    ),
                    _ => ("HTTP/1.1 404 Not Found", ""),
                };

                let resp = format!(
                    "{status_line}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (port, recorded, handle)
}

#[tokio::test]
async fn isapi_client_renames_camera_and_skips_redundant_osd_put() {
    let (port, recorded, handle) = spawn_mock_rename_server().await;
    let endpoint = IsapiEndpoint::new(IsapiScheme::Http, "127.0.0.1", port).expect("endpoint");
    let client = IsapiClient::new(endpoint, "admin", SecretString::from("pass".to_string()))
        .expect("client");

    let report = client
        .rename_camera("1", "CN01 - Cong chinh", true)
        .await
        .expect("rename channel 1");
    assert_eq!(report.input_proxy_channel, EndpointUpdateStatus::Updated);
    assert_eq!(report.input_proxy_video, EndpointUpdateStatus::Updated);
    assert_eq!(report.osd_overlay, EndpointUpdateStatus::Unchanged);

    {
        let puts = recorded.lock().expect("lock");
        assert_eq!(puts.len(), 2, "must not send redundant PUT to overlays");
        assert_eq!(puts[0].1, "/ISAPI/ContentMgmt/InputProxy/channels/1");
        assert!(puts[0].2.contains("<name>CN01 - Cong chinh</name>"));
        assert_eq!(puts[1].1, "/ISAPI/ContentMgmt/InputProxy/channels/1/video");
        assert!(puts[1].2.contains("<name>CN01 - Cong chinh</name>"));
    }

    // Channel 2 falls back to direct /System/Video/inputs/channels/2/overlays/channelNameOverlay
    let report2 = client
        .rename_camera("2", "CN02 - San sau", true)
        .await
        .expect("rename channel 2");
    assert_eq!(
        report2.input_proxy_channel,
        EndpointUpdateStatus::Unsupported
    );
    assert_eq!(report2.input_proxy_video, EndpointUpdateStatus::Unsupported);
    assert_eq!(report2.osd_overlay, EndpointUpdateStatus::Updated);

    {
        let puts = recorded.lock().expect("lock");
        assert_eq!(puts.len(), 3);
        assert_eq!(
            puts[2].1,
            "/ISAPI/System/Video/inputs/channels/2/overlays/channelNameOverlay"
        );
        assert!(puts[2].2.contains("<enabled>true</enabled>"));
        assert!(
            puts[2]
                .2
                .contains("<channelName>CN02 - San sau</channelName>")
        );
    }

    // Channel 3: /video returns 403 Forbidden, must NOT abort channel or OSD update
    let report3 = client
        .rename_camera("3", "CN03 - Kho hang", true)
        .await
        .expect("rename channel 3 with partial 403");
    assert_eq!(report3.input_proxy_channel, EndpointUpdateStatus::Updated);
    assert_eq!(
        report3.input_proxy_video,
        EndpointUpdateStatus::PermissionDenied
    );
    assert_eq!(report3.osd_overlay, EndpointUpdateStatus::Updated);

    handle.abort();
}
