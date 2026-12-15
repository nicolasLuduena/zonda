use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zondad::{
    DISCOVERY_FILE_NAME, DaemonClient, DaemonConfig, DiscoveryInfo, start_daemon,
};

fn zondad_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zondad")
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status_line = response.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, response)
}

fn wait_for_discovery(runtime_dir: &Path, timeout: Duration) -> DiscoveryInfo {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(info) = DiscoveryInfo::read_from_dir(runtime_dir) {
            return info;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {DISCOVERY_FILE_NAME} in {}",
            runtime_dir.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn adversarial_http_and_ws_security_rejects_bad_auth_origin_host_and_traversal() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    // Baseline valid authenticated request succeeds (200).
    let (ok_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(ok_status, 200, "valid loopback + bearer request must return 200");

    // (a) Missing or wrong bearer token -> 401 on HTTP and WS upgrade.
    let (missing_auth_status, _) = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(missing_auth_status, 401, "missing bearer token must return 401");

    let (wrong_auth_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(wrong_auth_status, 401, "wrong bearer token must return 401");

    let (ws_no_auth_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        ),
    );
    assert_eq!(
        ws_no_auth_status, 401,
        "unauthenticated WS upgrade must return 401"
    );

    // (b) Foreign or unexpected Origin header -> 403 on HTTP and WS upgrade (even with valid token!).
    for origin in [
        "https://evil.example",
        "http://evil.example",
        "null",
        "http://localhost:9999",
    ] {
        let (http_origin_status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(
            http_origin_status, 403,
            "HTTP request with Origin `{origin}` must return 403"
        );

        let (ws_origin_status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        assert_eq!(
            ws_origin_status, 403,
            "WS upgrade with Origin `{origin}` must return 403"
        );
    }

    // (c) Spoofed Host header (DNS rebinding) -> 403/400 on HTTP and WS upgrade (even with valid token!).
    for bad_host in [
        format!("evil.example:{port}"),
        format!("127.0.0.1.evil.example:{port}"),
        format!("localhost.evil.example:{port}"),
        "127.0.0.1:1".to_string(),
        "127.0.0.1".to_string(),
    ] {
        let (http_host_status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/health HTTP/1.1\r\nHost: {bad_host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            matches!(http_host_status, 400 | 403),
            "HTTP request with spoofed Host `{bad_host}` must return 400/403, got {http_host_status}"
        );

        let (ws_host_status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/ws HTTP/1.1\r\nHost: {bad_host}\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        assert!(
            matches!(ws_host_status, 400 | 403),
            "WS upgrade with spoofed Host `{bad_host}` must return 400/403, got {ws_host_status}"
        );
    }

    // Valid alternative loopback Host values (`localhost:<port>`, `[::1]:<port>`) are accepted.
    for valid_host in [format!("localhost:{port}"), format!("[::1]:{port}")] {
        let (status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/health HTTP/1.1\r\nHost: {valid_host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(
            status, 200,
            "valid loopback Host `{valid_host}` must return 200"
        );
    }

    // (d) Path-traversal project paths rejected with HTTP 400 across project routes.
    let traversal_bodies = [
        (
            "/v1/projects/new",
            r#"{"name":"../escaped"}"#.to_string(),
            "new project traversal name",
        ),
        (
            "/v1/projects/new",
            format!(r#"{{"name":"Safe","dir":"{}/sub/../escape"}}"#, tmp.path().display()),
            "new project traversal dir",
        ),
        (
            "/v1/projects/open",
            format!(r#"{{"path":"{}/sub/../escape"}}"#, tmp.path().display()),
            "open project traversal path",
        ),
        (
            "/v1/projects/snapshot",
            format!(r#"{{"project_dir":"{}/sub/../escape"}}"#, tmp.path().display()),
            "snapshot traversal path",
        ),
        (
            "/v1/projects/undo",
            format!(r#"{{"project_dir":"{}/sub/../escape"}}"#, tmp.path().display()),
            "undo traversal path",
        ),
        (
            "/v1/projects/redo",
            format!(r#"{{"project_dir":"{}/sub/../escape"}}"#, tmp.path().display()),
            "redo traversal path",
        ),
    ];

    for (endpoint, body, label) in traversal_bodies {
        let len = body.len();
        let (status, resp) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(
            status, 400,
            "{label} must return 400 Bad Request, got {status}:\n{resp}"
        );
    }

    // Traversal on WS query parameter is also rejected cleanly.
    let (ws_traversal_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/ws?project=/tmp/a/../b HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        ),
    );
    assert_eq!(
        ws_traversal_status, 400,
        "WS upgrade with .. traversal project query must return 400"
    );

    // Deeply nested JSON body rejected cleanly without panicking.
    let mut deep_body = String::new();
    for _ in 0..200 {
        deep_body.push('[');
    }
    for _ in 0..200 {
        deep_body.push(']');
    }
    let (deep_status, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{deep_body}",
            deep_body.len()
        ),
    );
    assert_eq!(
        deep_status, 400,
        "deeply nested JSON body must return 400 without panicking"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn bearer_token_never_appears_in_zondad_logs_or_error_responses() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("log-rt");
    let config_dir = tmp.path().join("log-cfg");
    let projects_dir = tmp.path().join("log-projects");

    let child = Command::new(zondad_bin())
        .args([
            "--runtime-dir",
            runtime_dir.to_string_lossy().as_ref(),
            "--config-dir",
            config_dir.to_string_lossy().as_ref(),
            "--projects-dir",
            projects_dir.to_string_lossy().as_ref(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zondad");

    let discovery = wait_for_discovery(&runtime_dir, Duration::from_secs(5));
    let token = discovery.token.clone();
    let port = discovery.port;

    // Exercise valid requests, failed auth, foreign origin, and traversal so logs see every path.
    let client = DaemonClient::from_discovery(discovery);
    let _ = client.health().await.expect("health");
    let _ = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong\r\nConnection: close\r\n\r\n"),
    );
    let (_, origin_resp) = send_raw_http(
        port,
        &format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        !origin_resp.contains(&token),
        "error response must never echo bearer token"
    );

    client.shutdown().await.expect("shutdown");
    let output = child.wait_with_output().expect("collect zondad output");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(&token),
        "bearer token leaked into zondad stdout:\n{stdout}"
    );
    assert!(
        !stderr.contains(&token),
        "bearer token leaked into zondad stderr:\n{stderr}"
    );
}
