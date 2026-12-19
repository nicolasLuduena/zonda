use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_DELIVERABLE, MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RUN_MEDIA_TOOL, McpServerConfig, McpTransport, StopReason,
    find_mock_acp_binary,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, DOCS_DIR_NAME, Deliverable, ExportFormat, Layer,
    LayerKind, PROJECT_FILE_NAME, Page, Transform2D, import_image_copy, init_project_in_dir,
    save_project_dir, write_copy_doc_atomic,
};
use zonda_engine::SnapshotKind;
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, WsEventStream,
    WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below workspace root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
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
        assert!(status.success());
        find_mock_acp_binary().expect("find zonda-mock-acp")
    })
    .clone()
}

fn seed_project(tmp: &TempDir, name: &str) -> PathBuf {
    let source_dir = tmp.path().join(format!("{name}-src"));
    fs::create_dir_all(&source_dir).expect("source dir");
    let src_img = source_dir.join("quad.png");
    fs::copy(fixture_quad_path(), &src_img).expect("copy fixture");

    let (canonical_dir, mut project) =
        init_project_in_dir(&tmp.path().join(name), name, "2026-12-15T10:00:00Z")
            .expect("init project");
    let media = import_image_copy(&canonical_dir, &src_img, "media-quad", None).expect("import");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(10, 12, 18, 255),
                    layers: vec![Layer {
                        id: "layer-1".to_string(),
                        name: "Hero".to_string(),
                        visible: true,
                        locked: true,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main Post".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
    let _ = write_copy_doc_atomic(&canonical_dir, "docs/caption.md", "Initial caption.\n")
        .expect("write caption");
    canonical_dir
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    stream.write_all(raw_request.as_bytes()).expect("write");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("http status");
    (status, body.to_string())
}

fn post_mcp(port: u16, token: &str, payload: &Value) -> (u16, String) {
    let body = serde_json::to_string(payload).expect("serialize");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    send_raw_http(port, &raw)
}

async fn collect_turn_text(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> (String, StopReason) {
    let mut text = String::new();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next_message())
            .await
            .expect("ws timeout")
            .expect("ws closed")
            .expect("ws decode");
        if let WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            event,
            ..
        } = msg
            && project_dir == expected_project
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
async fn per_session_mcp_token_is_scoped_to_mcp_and_project_and_revoked_on_thread_close() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let proj_a = seed_project(&tmp, "proj-a");
    let proj_b = seed_project(&tmp, "proj-b");
    let proj_a_str = proj_a.to_string_lossy().into_owned();
    let proj_b_str = proj_b.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let mut ws = client.connect_ws(Some(&proj_a)).await.expect("connect ws");
    let _ = ws.next_message().await;

    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("scoped-thread".to_string()),
            title: None,
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start thread");

    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a_str.clone(),
            thread_id: "scoped-thread".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt");

    let (echoed_json, stop) =
        collect_turn_text(&mut ws, &proj_a_str, "scoped-thread", &prompt.turn_id).await;
    assert_eq!(stop, StopReason::EndTurn);

    let servers: Vec<McpServerConfig> =
        serde_json::from_str(&echoed_json).expect("decode echoed mcpServers");
    assert_eq!(servers.len(), 1);
    let session_token = match &servers[0].transport {
        McpTransport::Http { headers, .. } => headers
            .get("Authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .expect("Bearer token")
            .to_string(),
        McpTransport::Stdio { .. } => panic!("expected Http transport"),
    };
    assert_ne!(
        session_token,
        daemon.discovery().token,
        "per-session MCP token must be distinct from the daemon token"
    );

    // 1. Session token works on /v1/mcp for proj_a even when project_dir is omitted.
    let (status, body) = post_mcp(
        port,
        &session_token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": MCP_TOOL_INSPECT_PROJECT, "arguments": {} }
        }),
    );
    assert_eq!(status, 200);
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], false);
    assert_eq!(parsed["result"]["structuredContent"]["project"]["title"], "proj-a");

    // 2. Session token is REJECTED on non-MCP routes (e.g. /v1/health, /v1/shutdown).
    let health_req = format!(
        "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {session_token}\r\nConnection: close\r\n\r\n"
    );
    let (health_status, _) = send_raw_http(port, &health_req);
    assert_eq!(health_status, 401, "session token must not access /v1/health");

    let shutdown_req = format!(
        "POST /v1/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {session_token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let (shutdown_status, _) = send_raw_http(port, &shutdown_req);
    assert_eq!(shutdown_status, 401, "session token must not access /v1/shutdown");

    // 3. Session token CANNOT access a different project (proj_b).
    let (status, cross_body) = post_mcp(
        port,
        &session_token,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": proj_b_str }
            }
        }),
    );
    assert_eq!(status, 200);
    let cross_parsed: Value = serde_json::from_str(&cross_body).expect("json");
    assert_eq!(
        cross_parsed["result"]["isError"], true,
        "session token must not inspect another project"
    );

    // 4. Closing the thread immediately revokes its session MCP token.
    let closed = client
        .close_chat_thread(&proj_a, "scoped-thread")
        .await
        .expect("close thread");
    assert!(closed.closed);

    let (revoked_status, _) = post_mcp(
        port,
        &session_token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list",
            "params": {}
        }),
    );
    assert_eq!(
        revoked_status, 401,
        "revoked per-session MCP token must return 401 after thread close"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn multi_tx_ai_turn_creates_single_pre_and_post_snapshot_and_restore_is_undoable() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let proj = seed_project(&tmp, "multi-tx-proj");
    let proj_str = proj.to_string_lossy().into_owned();
    let initial_json = fs::read(proj.join(PROJECT_FILE_NAME)).expect("initial zonda.json");
    let initial_caption =
        fs::read_to_string(proj.join(DOCS_DIR_NAME).join("caption.md")).expect("initial caption");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client.connect_ws(Some(&proj)).await.expect("ws");
    let _ = ws.next_message().await;

    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("multi-tx-thread".to_string()),
            title: None,
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start thread");

    let turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_str.clone(),
            thread_id: "multi-tx-thread".to_string(),
            prompt: "[mcp-multi-tx] Perform two sequential transactions".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt");

    let (_, stop) = collect_turn_text(&mut ws, &proj_str, "multi-tx-thread", &turn.turn_id).await;
    assert_eq!(stop, StopReason::EndTurn);

    let snaps = client
        .list_time_travel_snapshots(&proj)
        .await
        .expect("list snapshots")
        .snapshots;
    assert_eq!(
        snaps.len(),
        2,
        "2 MCP transactions in 1 AI turn must create exactly 1 pre-turn and 1 post-turn snapshot"
    );
    assert_eq!(snaps[0].kind, SnapshotKind::Auto);
    assert_eq!(snaps[0].revision, 2);
    assert_eq!(snaps[1].kind, SnapshotKind::Auto);
    assert_eq!(snaps[1].revision, 0);

    let post_json = fs::read(proj.join(PROJECT_FILE_NAME)).expect("post zonda.json");
    let post_caption =
        fs::read_to_string(proj.join(DOCS_DIR_NAME).join("caption.md")).expect("post caption");
    assert_ne!(post_json, initial_json);
    assert_ne!(post_caption, initial_caption);

    // Restore pre-turn snapshot -> reverts BOTH transactions in 1 click.
    let _ = client
        .restore_time_travel_snapshot(&proj, &snaps[1].snapshot_id)
        .await
        .expect("restore pre-turn");
    assert_eq!(fs::read(proj.join(PROJECT_FILE_NAME)).expect("restored json"), initial_json);
    assert_eq!(
        fs::read_to_string(proj.join(DOCS_DIR_NAME).join("caption.md")).expect("restored caption"),
        initial_caption
    );

    // Undo the restore -> returns to post-turn state across BOTH zonda.json and docs/caption.md!
    let _ = client.undo(&proj).await.expect("undo restore");
    assert_eq!(fs::read(proj.join(PROJECT_FILE_NAME)).expect("undone json"), post_json);
    assert_eq!(
        fs::read_to_string(proj.join(DOCS_DIR_NAME).join("caption.md")).expect("undone caption"),
        post_caption
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn mcp_protocol_errors_media_tools_plugin_reload_and_symlink_guards_behave_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let proj = seed_project(&tmp, "edge-mcp");
    let proj_str = proj.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    // notifications/initialized -> 202 Accepted
    let (status, _) = post_mcp(
        port,
        &token,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );
    assert_eq!(status, 202);

    // ping -> {}
    let (status, body) = post_mcp(
        port,
        &token,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    );
    assert_eq!(status, 200);
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"], json!({}));

    // unknown method -> -32601
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "nonexistent/method" }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["error"]["code"], -32601);

    // unknown tool -> -32602
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "evil_shell", "arguments": {} }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["error"]["code"], -32602);

    // wrong-type and unknown tool arguments -> isError: true
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 31,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": 12345 }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 32,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": proj_str, "unexpected_key": true }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    // run_media_tool: list_media, probe_media, and unsupported tool rejection
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RUN_MEDIA_TOOL,
                "arguments": { "project_dir": proj_str, "tool_name": "list_media" }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], false);
    assert_eq!(
        parsed["result"]["structuredContent"]["media"]
            .as_array()
            .expect("media")
            .len(),
        1
    );

    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RUN_MEDIA_TOOL,
                "arguments": {
                    "project_dir": proj_str,
                    "tool_name": "probe_media",
                    "args": { "media_id": "media-quad" }
                }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], false);
    assert_eq!(parsed["result"]["structuredContent"]["checksum_match"], true);

    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RUN_MEDIA_TOOL,
                "arguments": { "project_dir": proj_str, "tool_name": "rm_rf" }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    // inspect_deliverable missing -> isError: true
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_DELIVERABLE,
                "arguments": { "project_dir": proj_str, "deliverable_id": "does-not-exist" }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    // Failed transaction (locked layer) must return isError: true and leave zero snapshots.
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": proj_str,
                    "transaction": {
                        "label": "Transform locked layer",
                        "commands": [
                            {
                                "type": "transform_layer",
                                "composition_id": "comp-main",
                                "page_id": "page-1",
                                "layer_id": "layer-1",
                                "transform": { "x": 10.0, "y": 10.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 }
                            }
                        ]
                    }
                }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    // reload_plugins picks up a newly written project-local plugin manifest.
    let plugin_dir = proj.join("plugins").join("custom-pack");
    fs::create_dir_all(&plugin_dir).expect("plugin dir");
    fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "id": "custom.ai2.pack",
            "name": "AI2 Custom Pack",
            "version": "1.0.0",
            "platform_presets": []
        }))
        .expect("serialize plugin"),
    )
    .expect("write plugin");
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RELOAD_PLUGINS,
                "arguments": { "project_dir": proj_str }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], false);
    assert!(
        parsed["result"]["structuredContent"]["plugins"]
            .as_array()
            .expect("plugins")
            .iter()
            .any(|p| p["manifest"]["id"] == "custom.ai2.pack"),
        "reload_plugins via MCP must discover new project-local plugin"
    );

    // Symlink escape inside docs/ and assets/transcripts/ must be rejected cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, "SECRET").expect("write outside");

        symlink(&outside, proj.join(DOCS_DIR_NAME).join("escape.md")).expect("symlink doc");
        let (_, body) = post_mcp(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_INSPECT_COPY_DOCS,
                    "arguments": { "project_dir": proj_str, "path": "docs/escape.md" }
                }
            }),
        );
        let parsed: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed["result"]["isError"], true);
        fs::remove_file(proj.join(DOCS_DIR_NAME).join("escape.md")).expect("remove symlink");

        let transcripts = proj.join("assets").join("transcripts");
        fs::create_dir_all(&transcripts).expect("transcripts dir");
        symlink(&outside, transcripts.join("escape.txt")).expect("symlink transcript");
        let (_, body) = post_mcp(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_INSPECT_TRANSCRIPT,
                    "arguments": { "project_dir": proj_str }
                }
            }),
        );
        let parsed: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed["result"]["isError"], true);
    }

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn zondad_omits_http_mcp_server_when_agent_does_not_advertise_mcp_http_capability() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let proj = seed_project(&tmp, "no-http-mcp-proj");
    let proj_str = proj.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client.connect_ws(Some(&proj)).await.expect("connect ws");
    let _ = ws.next_message().await;

    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("no-http-thread".to_string()),
            title: None,
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec!["--no-mcp-http".to_string()]),
        })
        .await
        .expect("start thread without HTTP MCP capability");

    let turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_str.clone(),
            thread_id: "no-http-thread".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send echo prompt");

    let (echoed_json, stop) =
        collect_turn_text(&mut ws, &proj_str, "no-http-thread", &turn.turn_id).await;
    assert_eq!(stop, StopReason::EndTurn);

    let echoed_raw: Value = serde_json::from_str(&echoed_json).expect("decode echoed json");
    assert_eq!(
        echoed_raw,
        json!([]),
        "zondad must omit Zonda HTTP MCP server when agent does not advertise mcpCapabilities.http"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn mcp_tools_call_accepts_meta_and_daemon_opens_project_with_skipped_docs_entries() {
    let tmp = TempDir::new().expect("tempdir");
    let proj = seed_project(&tmp, "meta-and-docs-skip");
    let proj_str = proj.to_string_lossy().into_owned();

    // Seed oversized (> 512 KiB), non-UTF-8, and symlinked entries under docs/.
    fs::write(
        proj.join(DOCS_DIR_NAME).join("transcript.md"),
        "a".repeat(600 * 1024),
    )
    .expect("write 600 KiB transcript.md");
    fs::write(
        proj.join(DOCS_DIR_NAME).join("corrupt.md"),
        [0xff, 0xfe, 0xfd],
    )
    .expect("write non-utf8 doc");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside_brand = tmp.path().join("external-brand");
        fs::create_dir_all(&outside_brand).expect("create external brand dir");
        fs::write(outside_brand.join("guide.md"), "EXTERNAL SECRET").expect("write brand guide");
        symlink(&outside_brand, proj.join(DOCS_DIR_NAME).join("brand")).expect("symlink brand dir");
    }

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Daemon snapshot/open/time-travel operations must succeed on projects with non-Copy-Doc entries under docs/.
    let snap = client.snapshot(&proj).await.expect("open project snapshot");
    assert_eq!(snap.project.title, "meta-and-docs-skip");

    // MCP tools/call carrying standard `_meta` (e.g. progressToken) must succeed.
    let (status, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_COPY_DOCS,
                "arguments": { "project_dir": proj_str },
                "_meta": { "progressToken": "tok-progress-77" }
            }
        }),
    );
    assert_eq!(status, 200);
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], false);
    let docs = parsed["result"]["structuredContent"]["docs"]
        .as_array()
        .expect("docs array");
    assert_eq!(docs.len(), 1, "only valid docs/caption.md should be loaded");
    assert_eq!(docs[0]["path"], "docs/caption.md");

    // Explicit read of the oversized file still enforces hard validation guard.
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 78,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_COPY_DOCS,
                "arguments": {
                    "project_dir": proj_str,
                    "path": "docs/transcript.md"
                },
                "_meta": { "progressToken": 78 }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["result"]["isError"], true);

    // UpsertCopyDoc targeting an existing skipped/untracked file on disk must be refused cleanly
    // without overwriting or deleting the user's original file.
    let (_, body) = post_mcp(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 79,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": proj_str,
                    "transaction": {
                        "label": "Overwrite skipped oversized doc",
                        "commands": [
                            {
                                "type": "upsert_copy_doc",
                                "path": "docs/transcript.md",
                                "content": "overwritten"
                            }
                        ]
                    }
                }
            }
        }),
    );
    let parsed: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        parsed["result"]["isError"], true,
        "UpsertCopyDoc must refuse overwriting an existing skipped/untracked file on disk"
    );
    assert_eq!(
        fs::metadata(proj.join(DOCS_DIR_NAME).join("transcript.md"))
            .expect("transcript.md still exists")
            .len(),
        600 * 1024,
        "skipped oversized file must remain untouched byte-for-byte"
    );
    assert_eq!(
        fs::read(proj.join(DOCS_DIR_NAME).join("corrupt.md")).expect("corrupt.md intact"),
        vec![0xff, 0xfe, 0xfd]
    );
    assert_eq!(
        client.snapshot(&proj).await.expect("snap").revision,
        0,
        "rejected overwrite must not advance revision"
    );

    daemon.shutdown().await.expect("shutdown");
}
