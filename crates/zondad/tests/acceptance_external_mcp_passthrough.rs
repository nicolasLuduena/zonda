//! Frozen acceptance and adversarial tests for GitHub Issue #135
//! (`A1: External MCP Server Registry & ACP session/new Passthrough` — `zondad` layer).
//!
//! Verifies:
//! - Security middleware on `/v1/external-mcp*` (missing/wrong bearer token -> 401, foreign
//!   `Origin` -> 403, spoofed `Host` -> 400/403, oversized/deeply nested JSON -> 4xx, path
//!   traversal `config_dir` -> 400, validation errors -> 400).
//! - CRUD via `DaemonClient` persists strictly in `<config_dir>/external-mcp.json` (`0600` on
//!   Unix), redacts all header/env values in HTTP API responses, and NEVER writes to `zonda.json`
//!   or any Project directory.
//! - ACP `session/new` passthrough via `zondad` (`POST /v1/chats/prompt` + `zonda-mock-acp`):
//!   - Passes BOTH the built-in `zonda` MCP server and all enabled External MCP Servers (`Http`
//!     and `Stdio`), with `${env:NAME}` references resolved strictly in memory at launch time.
//!   - Redacts resolved secret values and literal header/env secrets from persisted chat logs
//!     (`<project>/.zonda/chats/<thread>.json`), `POST /v1/chats/get`, and `zondad` logs.
//!   - Missing secret in an enabled server fails cleanly with a structured 4xx error without
//!     leaking other secrets, crashing `zondad`, or corrupting the chat thread.
//!   - Disabling (`toggle`) or deleting an External MCP Server excludes it from subsequent ACP
//!     `session/new` calls (including on the same thread and on a new thread).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;
use tokio::time::timeout;
use zonda_acp::{
    AgentEvent, AgentProfileKind, CHATS_DIR_NAME, EXTERNAL_MCP_FILE_NAME, ExternalMcpServer,
    McpServerConfig, McpTransport, REDACTED_VALUE, StopReason, ZONDA_MCP_SERVER_NAME,
    find_mock_acp_binary,
};
use zonda_doc::{PROJECT_FILE_NAME, init_project_in_dir};
use zonda_proto::DEFAULT_MAX_PROTO_JSON_BYTES;
use zondad::{
    ChatPromptRequest, ChatStartRequest, DISCOVERY_FILE_NAME, DaemonClient, DaemonConfig,
    DaemonError, DiscoveryInfo, WsEventStream, WsServerMessage, start_daemon,
};

fn zondad_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zondad")
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below workspace root")
        .to_path_buf()
}

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root())
            .status()
            .expect("build zonda-mock-acp");
        assert!(status.success(), "failed to build zonda-mock-acp");
        find_mock_acp_binary().expect("find zonda-mock-acp")
    })
    .clone()
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn take(&mut self) -> Option<Child> {
        self.0.take()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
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

fn wait_for_discovery(runtime_dir: &Path, timeout_dur: Duration) -> DiscoveryInfo {
    let deadline = Instant::now() + timeout_dur;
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

async fn collect_turn_text(
    ws: &mut WsEventStream,
    expected_proj: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> (String, StopReason) {
    let mut text = String::new();
    let deadline = Duration::from_secs(10);
    loop {
        let msg = timeout(deadline, ws.next_message())
            .await
            .expect("timed out waiting for WS AgentEvent")
            .expect("WS closed early")
            .expect("decode WS frame");
        if let WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            event,
            ..
        } = msg
            && project_dir == expected_proj
            && thread_id == expected_thread
            && turn_id == expected_turn
        {
            match event {
                AgentEvent::MessageChunk { text: chunk } => text.push_str(&chunk),
                AgentEvent::TurnCompleted { stop_reason } => return (text, stop_reason),
                AgentEvent::TurnFailed { error } => panic!("unexpected TurnFailed: {error}"),
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn external_mcp_endpoints_enforce_security_middleware_bounds_and_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    // 1. Missing or wrong bearer token -> 401 across all /v1/external-mcp* routes.
    let protected_requests = [
        ("GET", "/v1/external-mcp", ""),
        ("POST", "/v1/external-mcp/upsert", r#"{"server":{"name":"a","enabled":true,"transport":{"type":"http","url":"https://mcp.example.com/v1","headers":[]},"allow_insecure_loopback":false}}"#),
        ("POST", "/v1/external-mcp/toggle", r#"{"name":"a","enabled":false}"#),
        ("POST", "/v1/external-mcp/delete", r#"{"name":"a"}"#),
    ];
    for (method, path, body) in protected_requests {
        let len_hdr = if body.is_empty() {
            String::new()
        } else {
            format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len())
        };
        let (no_auth, _) = send_raw_http(
            port,
            &format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{len_hdr}Connection: close\r\n\r\n{body}"),
        );
        assert_eq!(no_auth, 401, "{method} {path} without bearer token must return 401");

        let (bad_auth, _) = send_raw_http(
            port,
            &format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer invalidtoken\r\n{len_hdr}Connection: close\r\n\r\n{body}"),
        );
        assert_eq!(bad_auth, 401, "{method} {path} with wrong bearer token must return 401");
    }

    // 2. Foreign Origin -> 403 even with valid token.
    for origin in ["https://evil.example", "null"] {
        let (status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/external-mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(
            status, 403,
            "GET /v1/external-mcp with Origin `{origin}` must return 403"
        );
    }

    // 3. Spoofed Host (DNS rebinding) -> 400/403 even with valid token.
    let (host_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/external-mcp HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        matches!(host_status, 400 | 403),
        "spoofed Host on /v1/external-mcp must return 400/403, got {host_status}"
    );

    // 4. Deeply nested JSON body -> 400 without panicking.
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
            "POST /v1/external-mcp/upsert HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{deep_body}",
            deep_body.len()
        ),
    );
    assert_eq!(
        deep_status, 400,
        "deeply nested JSON body on /v1/external-mcp/upsert must return 400"
    );

    // 5. Oversized request body (> DEFAULT_MAX_PROTO_JSON_BYTES) -> 4xx (413 or 400).
    let huge_pad = "a".repeat(DEFAULT_MAX_PROTO_JSON_BYTES + 2048);
    let huge_body = format!(r#"{{"server":{{"name":"{huge_pad}"}}}}"#);
    let (huge_status, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/external-mcp/upsert HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{huge_body}",
            huge_body.len()
        ),
    );
    assert!(
        matches!(huge_status, 400 | 413),
        "oversized body on /v1/external-mcp/upsert must return 400/413, got {huge_status}"
    );

    // 6. Traversal config_dir rejected -> 400.
    let (trav_get, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/external-mcp?config_dir=..%2Fescape HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(
        trav_get, 400,
        "traversal config_dir query param must return 400"
    );

    // 7. Validation errors via HTTP API (reserved "zonda", shell /bin/sh, remote http://) -> 400.
    let invalid_payloads = [
        (
            "reserved zonda name",
            json!({
                "server": {
                    "name": "zonda",
                    "enabled": true,
                    "transport": { "type": "http", "url": "https://mcp.example.com/v1", "headers": [] },
                    "allow_insecure_loopback": false
                }
            }),
        ),
        (
            "shell interpreter /bin/sh",
            json!({
                "server": {
                    "name": "bad-shell",
                    "enabled": true,
                    "transport": { "type": "stdio", "command": "/bin/sh", "args": ["-c", "id"], "env": {} },
                    "allow_insecure_loopback": false
                }
            }),
        ),
        (
            "remote insecure http",
            json!({
                "server": {
                    "name": "bad-http",
                    "enabled": true,
                    "transport": { "type": "http", "url": "http://mcp.example.com/v1", "headers": [] },
                    "allow_insecure_loopback": true
                }
            }),
        ),
    ];
    for (label, payload) in invalid_payloads {
        let body = serde_json::to_string(&payload).expect("serialize invalid payload");
        let (status, resp) = send_raw_http(
            port,
            &format!(
                "POST /v1/external-mcp/upsert HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(
            status, 400,
            "invalid upsert ({label}) must return 400, got {status}:\n{resp}"
        );
    }

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn external_mcp_crud_persists_user_scoped_0600_redacts_api_and_never_touches_project() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("crud-rt");
    let config_dir = tmp.path().join("crud-cfg");
    let projects_dir = tmp.path().join("crud-projects");

    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("isolation-studio"),
        "Isolation Studio",
        "2026-12-20T00:00:00Z",
    )
    .expect("init project");
    let zonda_json_path = project_dir.join(PROJECT_FILE_NAME);
    let initial_zonda_json = fs::read(&zonda_json_path).expect("read initial zonda.json");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    let initial = client
        .list_external_mcp_servers(None)
        .await
        .expect("list empty external mcp servers");
    assert!(initial.servers.is_empty());

    let raw_http_secret = "Bearer sk-crud-literal-http-secret-44444";
    let raw_stdio_secret = "sk-crud-literal-stdio-secret-55555";

    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), raw_http_secret.to_string());
    let http_srv = ExternalMcpServer {
        name: "design-api".to_string(),
        enabled: true,
        transport: McpTransport::Http {
            url: "https://mcp.design.example/v1".to_string(),
            headers,
        },
        allow_insecure_loopback: false,
    };

    let upserted_http = client
        .upsert_external_mcp_server(http_srv, None)
        .await
        .expect("upsert design-api");
    assert_eq!(upserted_http.server.name, "design-api");
    assert!(upserted_http.server.enabled);
    assert_eq!(upserted_http.servers.len(), 1);
    match &upserted_http.server.transport {
        McpTransport::Http { headers, .. } => {
            assert_eq!(
                headers.get("Authorization").map(String::as_str),
                Some(REDACTED_VALUE),
                "upsert API response must redact HTTP header values"
            );
        }
        McpTransport::Stdio { .. } => panic!("expected Http transport"),
    }

    let mut env = BTreeMap::new();
    env.insert("PROVIDER_SECRET".to_string(), raw_stdio_secret.to_string());
    let stdio_srv = ExternalMcpServer {
        name: "local-indexer".to_string(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "@example/indexer".to_string()],
            env,
        },
        allow_insecure_loopback: false,
    };
    let upserted_stdio = client
        .upsert_external_mcp_server(stdio_srv, None)
        .await
        .expect("upsert local-indexer");
    assert_eq!(upserted_stdio.servers.len(), 2);
    match &upserted_stdio.server.transport {
        McpTransport::Stdio { env, .. } => {
            assert_eq!(
                env.get("PROVIDER_SECRET").map(String::as_str),
                Some(REDACTED_VALUE),
                "upsert API response must redact Stdio env values"
            );
        }
        McpTransport::Http { .. } => panic!("expected Stdio transport"),
    }

    // Raw GET /v1/external-mcp response body must NEVER contain any raw literal secret.
    let (get_status, raw_get_resp) = send_raw_http(
        port,
        &format!(
            "GET /v1/external-mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(get_status, 200);
    assert!(!raw_get_resp.contains(raw_http_secret));
    assert!(!raw_get_resp.contains(raw_stdio_secret));

    // Persisted strictly under <config_dir>/external-mcp.json with 0600 permissions on Unix.
    let persisted_path = config_dir.join(EXTERNAL_MCP_FILE_NAME);
    assert!(
        persisted_path.is_file(),
        "expected user-scoped config at {}",
        persisted_path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&persisted_path)
            .expect("stat persisted external-mcp.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "external-mcp.json must have 0600 permissions, got {mode:04o}"
        );
    }

    // Project directory and zonda.json must NEVER be touched.
    assert_eq!(
        fs::read(&zonda_json_path).expect("re-read zonda.json"),
        initial_zonda_json,
        "zonda.json must remain byte-for-byte untouched"
    );
    assert!(!project_dir.join(EXTERNAL_MCP_FILE_NAME).exists());
    assert!(!project_dir.join(".zonda").join(EXTERNAL_MCP_FILE_NAME).exists());

    // Toggle disabled, verify redacted response, then delete.
    let toggled = client
        .toggle_external_mcp_server("design-api", false, None)
        .await
        .expect("toggle design-api off");
    assert!(!toggled.server.enabled);

    let deleted = client
        .delete_external_mcp_server("design-api", None)
        .await
        .expect("delete design-api");
    assert_eq!(deleted.deleted, "design-api");
    assert_eq!(deleted.servers.len(), 1);
    assert_eq!(deleted.servers[0].name, "local-indexer");

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn acp_session_new_passes_builtin_and_enabled_external_mcp_resolves_env_redacts_chat_logs_and_handles_toggle_delete_and_missing_secrets() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("pass-rt");
    let config_dir = tmp.path().join("pass-cfg");
    let projects_dir = tmp.path().join("pass-projects");

    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("passthrough-studio"),
        "Passthrough Studio",
        "2026-12-20T00:00:00Z",
    )
    .expect("init project");
    let project_str = project_dir.to_string_lossy().into_owned();
    let zonda_json_before = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");

    let http_env_secret = "zonda-test-135-http-resolved-secret-88888";
    let stdio_env_secret = "zonda-test-135-stdio-resolved-secret-77777";
    let literal_header_secret = "zonda-test-135-literal-header-secret-66666";

    // Spawn real zondad subprocess with explicit secret env vars (zero process-global env mutation!)
    // and piped stdout/stderr so we can verify secrets never leak into daemon logs.
    let child = ProcessCommand::new(zondad_bin())
        .args([
            "--runtime-dir",
            runtime_dir.to_string_lossy().as_ref(),
            "--config-dir",
            config_dir.to_string_lossy().as_ref(),
            "--projects-dir",
            projects_dir.to_string_lossy().as_ref(),
        ])
        .env("ZONDA_TEST_135_HTTP_TOKEN", http_env_secret)
        .env("ZONDA_TEST_135_STDIO_SECRET", stdio_env_secret)
        .env_remove("ZONDA_TEST_135_UNSET_VAR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zondad");
    let mut daemon_guard = ChildGuard::new(child);

    let discovery = wait_for_discovery(&runtime_dir, Duration::from_secs(5));
    let client = DaemonClient::from_discovery(discovery);

    // Register enabled HTTPS server (with ${env:...} + literal secret) and enabled Stdio server (with ${env:...}).
    let mut http_headers = BTreeMap::new();
    http_headers.insert(
        "Authorization".to_string(),
        "Bearer ${env:ZONDA_TEST_135_HTTP_TOKEN}".to_string(),
    );
    http_headers.insert(
        "X-Literal-Secret".to_string(),
        literal_header_secret.to_string(),
    );
    client
        .upsert_external_mcp_server(
            ExternalMcpServer {
                name: "remote-assets".to_string(),
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://mcp.assets.example/v1".to_string(),
                    headers: http_headers,
                },
                allow_insecure_loopback: false,
            },
            None,
        )
        .await
        .expect("upsert remote-assets");

    let mut stdio_env = BTreeMap::new();
    stdio_env.insert(
        "TOOL_SECRET".to_string(),
        "${env:ZONDA_TEST_135_STDIO_SECRET}".to_string(),
    );
    client
        .upsert_external_mcp_server(
            ExternalMcpServer {
                name: "local-tools".to_string(),
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "zonda-mock-tool".to_string(),
                    args: vec!["--serve".to_string()],
                    env: stdio_env,
                },
                allow_insecure_loopback: false,
            },
            None,
        )
        .await
        .expect("upsert local-tools");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _ = ws.next_message().await;

    // 1. Start thread and send `[mcp-echo-servers]`: session/new must include built-in `zonda`
    //    AND both enabled external servers with `${env:NAME}` resolved in memory!
    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("thread-ext-mcp".to_string()),
            title: Some("External MCP Test".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start thread");

    let prompt1 = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "thread-ext-mcp".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt 1");

    let (echoed1, stop1) =
        collect_turn_text(&mut ws, &project_str, "thread-ext-mcp", &prompt1.turn_id).await;
    assert_eq!(stop1, StopReason::EndTurn);

    let servers1: Vec<McpServerConfig> =
        serde_json::from_str(&echoed1).expect("decode echoed mcpServers 1");
    assert_eq!(
        servers1.len(),
        3,
        "session/new must pass built-in zonda + 2 enabled external MCP servers, got: {servers1:?}"
    );
    assert!(
        servers1.iter().any(|s| s.name == ZONDA_MCP_SERVER_NAME),
        "built-in `zonda` MCP server must be present"
    );

    let remote_cfg = servers1
        .iter()
        .find(|s| s.name == "remote-assets")
        .expect("remote-assets server passed in session/new");
    match &remote_cfg.transport {
        McpTransport::Http { url, headers } => {
            assert_eq!(url, "https://mcp.assets.example/v1");
            assert_eq!(
                headers.get("Authorization").map(String::as_str),
                Some("Bearer zonda-test-135-http-resolved-secret-88888"),
                "${{env:ZONDA_TEST_135_HTTP_TOKEN}} must be resolved in memory at launch time"
            );
            assert_eq!(
                headers.get("X-Literal-Secret").map(String::as_str),
                Some(literal_header_secret)
            );
        }
        McpTransport::Stdio { .. } => panic!("expected Http transport for remote-assets"),
    }

    let stdio_cfg = servers1
        .iter()
        .find(|s| s.name == "local-tools")
        .expect("local-tools server passed in session/new");
    match &stdio_cfg.transport {
        McpTransport::Stdio { command, args, env } => {
            assert_eq!(command, "zonda-mock-tool");
            assert_eq!(args, &vec!["--serve".to_string()]);
            assert_eq!(
                env.get("TOOL_SECRET").map(String::as_str),
                Some(stdio_env_secret),
                "${{env:ZONDA_TEST_135_STDIO_SECRET}} must be resolved in memory at launch time"
            );
        }
        McpTransport::Http { .. } => panic!("expected Stdio transport for local-tools"),
    }

    // 2. Verify persisted chat log under `<project>/.zonda/chats/<thread>.json` AND
    //    `POST /v1/chats/get` NEVER contain resolved secrets or literal header secrets!
    let chat_file_path = project_dir
        .join(".zonda")
        .join(CHATS_DIR_NAME)
        .join("thread-ext-mcp.json");
    let persisted_chat_raw =
        fs::read_to_string(&chat_file_path).expect("read persisted chat thread JSON");
    for secret in [http_env_secret, stdio_env_secret, literal_header_secret] {
        assert!(
            !persisted_chat_raw.contains(secret),
            "persisted chat log must redact secret `{secret}`"
        );
    }

    let thread_resp = client
        .get_chat_thread(&project_dir, "thread-ext-mcp")
        .await
        .expect("POST /v1/chats/get");
    let thread_resp_json =
        serde_json::to_string(&thread_resp).expect("serialize get_chat_thread response");
    for secret in [http_env_secret, stdio_env_secret, literal_header_secret] {
        assert!(
            !thread_resp_json.contains(secret),
            "POST /v1/chats/get response must redact secret `{secret}`"
        );
    }

    // 3. Disabling `local-tools` excludes it from subsequent `session/new` even on the SAME thread!
    client
        .toggle_external_mcp_server("local-tools", false, None)
        .await
        .expect("disable local-tools");

    let prompt2 = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "thread-ext-mcp".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt 2 after toggle");

    let (echoed2, stop2) =
        collect_turn_text(&mut ws, &project_str, "thread-ext-mcp", &prompt2.turn_id).await;
    assert_eq!(stop2, StopReason::EndTurn);
    let servers2: Vec<McpServerConfig> =
        serde_json::from_str(&echoed2).expect("decode echoed mcpServers 2");
    let names2: Vec<&str> = servers2.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names2.len(),
        2,
        "disabled local-tools must be excluded from session/new, got: {names2:?}"
    );
    assert!(names2.contains(&ZONDA_MCP_SERVER_NAME));
    assert!(names2.contains(&"remote-assets"));
    assert!(!names2.contains(&"local-tools"));

    // 4. Deleting `remote-assets` excludes it from subsequent `session/new` on a new thread!
    client
        .delete_external_mcp_server("remote-assets", None)
        .await
        .expect("delete remote-assets");

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("thread-after-delete".to_string()),
            title: None,
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start thread-after-delete");

    let prompt3 = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "thread-after-delete".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt 3 after delete");
    let (echoed3, stop3) = collect_turn_text(
        &mut ws,
        &project_str,
        "thread-after-delete",
        &prompt3.turn_id,
    )
    .await;
    assert_eq!(stop3, StopReason::EndTurn);
    let servers3: Vec<McpServerConfig> =
        serde_json::from_str(&echoed3).expect("decode echoed mcpServers 3");
    assert_eq!(servers3.len(), 1);
    assert_eq!(servers3[0].name, ZONDA_MCP_SERVER_NAME);

    // 5. Missing secret in an enabled server surfaces a clear structured 4xx error without
    //    leaking any secrets, crashing zondad, or corrupting the thread.
    let mut missing_headers = BTreeMap::new();
    missing_headers.insert(
        "Authorization".to_string(),
        "Bearer ${env:ZONDA_TEST_135_UNSET_VAR}".to_string(),
    );
    client
        .upsert_external_mcp_server(
            ExternalMcpServer {
                name: "broken-secret-server".to_string(),
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://broken.example/mcp".to_string(),
                    headers: missing_headers,
                },
                allow_insecure_loopback: false,
            },
            None,
        )
        .await
        .expect("upsert broken-secret-server");

    let missing_res = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "thread-after-delete".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await;
    match missing_res {
        Err(DaemonError::HttpStatus { status, message }) => {
            assert!(
                (400..500).contains(&status),
                "missing secret should return a 4xx diagnostic status, got {status}: {message}"
            );
            assert!(
                message.contains("ZONDA_TEST_135_UNSET_VAR")
                    || message.contains("broken-secret-server"),
                "missing secret diagnostic must identify the missing key or server, got: {message}"
            );
            for secret in [http_env_secret, stdio_env_secret, literal_header_secret] {
                assert!(!message.contains(secret));
            }
        }
        other => panic!("expected HttpStatus error for missing secret, got {other:?}"),
    }

    // Daemon remains healthy and thread remains intact & readable.
    let health = client.health().await.expect("zondad remains healthy");
    assert_eq!(health.status, "ok");
    let intact_thread = client
        .get_chat_thread(&project_dir, "thread-after-delete")
        .await
        .expect("thread remains intact after missing secret error");
    assert_eq!(intact_thread.thread.turns.len(), 1);

    // Disabling the broken server unblocks prompts immediately.
    client
        .toggle_external_mcp_server("broken-secret-server", false, None)
        .await
        .expect("disable broken-secret-server");
    let prompt4 = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "thread-after-delete".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("prompt succeeds after disabling broken server");
    let (_, stop4) = collect_turn_text(
        &mut ws,
        &project_str,
        "thread-after-delete",
        &prompt4.turn_id,
    )
    .await;
    assert_eq!(stop4, StopReason::EndTurn);

    // Project zonda.json was never modified by any External MCP operation.
    assert_eq!(
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("re-read zonda.json"),
        zonda_json_before
    );

    ws.close().await.expect("close ws");
    client.shutdown().await.expect("shutdown zondad");

    // Verify zondad stdout/stderr never logged any secret values.
    let child = daemon_guard.take().expect("take child");
    let output = child.wait_with_output().expect("wait for zondad exit");
    let combined_logs = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for secret in [http_env_secret, stdio_env_secret, literal_header_secret] {
        assert!(
            !combined_logs.contains(secret),
            "zondad logs must never contain secret `{secret}`"
        );
    }
}
