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
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RUN_MEDIA_TOOL, StopReason, ZONDA_MCP_TOOL_NAMES,
    find_mock_acp_binary,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, DOCS_DIR_NAME, Deliverable, ExportFormat, Layer,
    LayerKind, PROJECT_FILE_NAME, Page, Transform2D, import_image_copy, init_project_in_dir,
    save_project_dir, sha256_file, write_copy_doc_atomic,
};
use zonda_engine::{ProjectEngine, SnapshotKind};
use zonda_proto::{Command as ProtoCommand, Transaction};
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
            .expect("build zonda-mock-acp binary for integration test");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
    })
    .clone()
}

fn seed_project_with_copy_doc_and_transcript(tmp: &TempDir, name: &str) -> (PathBuf, PathBuf) {
    let source_dir = tmp.path().join(format!("{name}-source"));
    fs::create_dir_all(&source_dir).expect("create source dir");
    let external_source = source_dir.join("external_quad.png");
    fs::copy(fixture_quad_path(), &external_source).expect("copy fixture");

    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "AI2 Campaign Studio", "2026-12-15T10:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &external_source, "media-quad", None)
        .expect("import fixture image");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Original Slide 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Image".to_string(),
                        visible: true,
                        locked: false,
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
            name: "Launch Post".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");

    let _ = write_copy_doc_atomic(
        &canonical_dir,
        "docs/caption.md",
        "# Launch Caption\n\nOriginal launch copy before AI turn.\n",
    )
    .expect("write initial copy doc");

    let transcripts_dir = canonical_dir.join("assets").join("transcripts");
    fs::create_dir_all(&transcripts_dir).expect("create transcripts dir");
    fs::write(
        transcripts_dir.join("media-quad.json"),
        serde_json::to_string_pretty(&json!({
            "media_id": "media-quad",
            "language": "en",
            "segments": [
                { "start_ms": 0, "end_ms": 2500, "text": "Welcome to Zonda Studio." }
            ]
        }))
        .expect("serialize transcript"),
    )
    .expect("write transcript fixture");

    (canonical_dir, external_source)
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status_line = head.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, head.to_string(), body.to_string())
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, resp_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&resp_body)
        .unwrap_or_else(|err| panic!("expected JSON MCP response (status {status}): {err}\nbody: {resp_body}"));
    (status, parsed)
}

async fn wait_for_ws_turn_completion(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_diff = false;

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next_message())
            .await
            .expect("timed out waiting for WS turn completion")
            .expect("WS closed before turn completion")
            .expect("WS decode");

        match msg {
            WsServerMessage::Diff { project_dir, .. } if project_dir == expected_project => {
                saw_diff = true;
            }
            WsServerMessage::AgentEvent {
                project_dir,
                thread_id,
                turn_id,
                event,
                ..
            } if project_dir == expected_project
                && thread_id == expected_thread
                && turn_id == expected_turn =>
            {
                let done = matches!(
                    event,
                    AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
                );
                events.push(event);
                if done {
                    return (events, saw_diff);
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn mcp_server_exposes_all_seven_zonda_tools_over_token_gated_loopback_http() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, _) = seed_project_with_copy_doc_and_transcript(&tmp, "mcp-tools-proj");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    // 1. MCP initialize
    let (status, init_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "acceptance-test", "version": "0.1.0" },
                "capabilities": {}
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "zonda-mcp");

    // 2. MCP tools/list exposes all 7 required tools
    let (status, list_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    );
    assert_eq!(status, 200);
    let tool_names: Vec<&str> = list_resp["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    for expected in ZONDA_MCP_TOOL_NAMES {
        assert!(
            tool_names.contains(&expected),
            "MCP tools/list missing required tool `{expected}`; got {tool_names:?}"
        );
    }

    // 3. inspect_project
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": project_str }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    assert_eq!(
        resp["result"]["structuredContent"]["project"]["title"],
        "AI2 Campaign Studio"
    );

    // 4. inspect_deliverable
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_DELIVERABLE,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-main"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    assert_eq!(
        resp["result"]["structuredContent"]["deliverable"]["id"],
        "deliv-main"
    );
    assert_eq!(
        resp["result"]["structuredContent"]["composition"]["id"],
        "comp-main"
    );

    // 5. inspect_copy_docs
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_COPY_DOCS,
                "arguments": {
                    "project_dir": project_str,
                    "path": "docs/caption.md"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    let docs = resp["result"]["structuredContent"]["docs"]
        .as_array()
        .expect("docs array");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["path"], "docs/caption.md");
    assert!(
        docs[0]["content"]
            .as_str()
            .expect("content")
            .contains("Original launch copy")
    );

    // 6. inspect_transcript
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_TRANSCRIPT,
                "arguments": {
                    "project_dir": project_str,
                    "media_id": "media-quad"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    let transcripts = resp["result"]["structuredContent"]["transcripts"]
        .as_array()
        .expect("transcripts array");
    assert_eq!(transcripts.len(), 1);
    assert!(
        transcripts[0]["content"]
            .as_str()
            .expect("transcript content")
            .contains("Welcome to Zonda Studio.")
    );

    // 7. dispatch_transaction
    let tx = Transaction::new(
        "Direct MCP multi-edit",
        vec![
            ProtoCommand::RenamePage {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                name: "Direct MCP Slide".to_string(),
            },
            ProtoCommand::UpsertCopyDoc {
                path: "docs/caption.md".to_string(),
                content: "# Updated Caption\n\nEdited via MCP dispatch_transaction.\n".to_string(),
            },
        ],
    )
    .expect("valid multi-edit tx");
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": project_str,
                    "transaction": tx
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    assert_eq!(resp["result"]["structuredContent"]["revision"], 1);
    assert!(
        fs::read_to_string(canonical_project.join(DOCS_DIR_NAME).join("caption.md"))
            .expect("read updated caption")
            .contains("Edited via MCP dispatch_transaction.")
    );

    // 8. run_media_tool
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RUN_MEDIA_TOOL,
                "arguments": {
                    "project_dir": project_str,
                    "tool_name": "verify_media",
                    "args": { "media_id": "media-quad" }
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    assert_eq!(resp["result"]["structuredContent"]["verified"], true);

    // 9. reload_plugins
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RELOAD_PLUGINS,
                "arguments": { "project_dir": project_str }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false);
    assert!(
        !resp["result"]["structuredContent"]["platform_presets"]
            .as_array()
            .expect("presets array")
            .is_empty(),
        "built-in platform presets must be reported by reload_plugins"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn e2e_mock_acp_agent_discovers_mcp_edits_comp_and_copy_doc_and_restores_pre_turn_snapshot() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, external_source) =
        seed_project_with_copy_doc_and_transcript(&tmp, "e2e-ai-turn");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let zonda_json_path = canonical_project.join(PROJECT_FILE_NAME);
    let caption_path = canonical_project.join(DOCS_DIR_NAME).join("caption.md");
    let pre_turn_zonda_json = fs::read(&zonda_json_path).expect("read initial zonda.json");
    let pre_turn_caption = fs::read_to_string(&caption_path).expect("read initial caption.md");
    let initial_source_sha = sha256_file(&external_source).expect("source sha");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client
        .connect_ws(Some(&canonical_project))
        .await
        .expect("connect WS");
    let hello = ws
        .next_message()
        .await
        .expect("hello frame")
        .expect("decode hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // Start mock ACP thread. zondad MUST automatically pass the token-gated Zonda MCP server in session/new.
    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("ai2-e2e-thread".to_string()),
            title: Some("AI2 MCP Edit Turn".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.thread.id, "ai2-e2e-thread");

    // Turn 1 (read-only inspection): must NOT create spurious Time Travel Snapshots.
    let inspect_turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "ai2-e2e-thread".to_string(),
            prompt: "[mcp-inspect-only] Inspect project and tools".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send inspect-only prompt");
    let (inspect_events, _) = wait_for_ws_turn_completion(
        &mut ws,
        &project_str,
        "ai2-e2e-thread",
        &inspect_turn.turn_id,
    )
    .await;
    assert!(
        inspect_events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "inspect-only turn must complete cleanly, got: {inspect_events:?}"
    );
    let after_inspect_snaps = client
        .list_time_travel_snapshots(&canonical_project)
        .await
        .expect("list snapshots after inspect");
    assert!(
        after_inspect_snaps.snapshots.is_empty(),
        "read-only AI turn must not create Time Travel Snapshots"
    );

    // Turn 2 (multi-edit MCP workflow): discovers tools from session/new mcpServers, inspects Project,
    // dispatches a multi-edit Transaction editing BOTH a Composition and docs/caption.md (plus creating docs/notes.md).
    let edit_turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "ai2-e2e-thread".to_string(),
            prompt: "[mcp-edit] Rename page-1 and update docs/caption.md".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send mcp-edit prompt");

    let (edit_events, saw_ws_diff) =
        wait_for_ws_turn_completion(&mut ws, &project_str, "ai2-e2e-thread", &edit_turn.turn_id)
            .await;
    assert!(
        edit_events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "mcp-edit turn must complete with EndTurn, got: {edit_events:?}"
    );
    assert!(
        saw_ws_diff,
        "MCP dispatch_transaction must broadcast a live WsServerMessage::Diff"
    );

    // Verify both zonda.json (Composition) and docs/*.md (Copy Doc) were modified by the agent's MCP Transaction.
    let post_turn_zonda_json = fs::read(&zonda_json_path).expect("read post-turn zonda.json");
    assert_ne!(
        post_turn_zonda_json, pre_turn_zonda_json,
        "zonda.json must reflect Composition edits from MCP Transaction"
    );
    let post_turn_caption = fs::read_to_string(&caption_path).expect("read post-turn caption.md");
    assert_ne!(
        post_turn_caption, pre_turn_caption,
        "docs/caption.md must reflect Copy Doc edit from MCP Transaction"
    );
    let notes_path = canonical_project.join(DOCS_DIR_NAME).join("notes.md");
    assert!(
        notes_path.is_file(),
        "agent multi-edit Transaction should create docs/notes.md"
    );

    // Verify automatic pre-turn and post-turn snapshots exist in .zonda/history.db!
    let snap_list = client
        .list_time_travel_snapshots(&canonical_project)
        .await
        .expect("list snapshots after AI edit turn");
    assert_eq!(
        snap_list.snapshots.len(),
        2,
        "expected exactly 2 automatic snapshots (pre-turn + post-turn), got: {:?}",
        snap_list.snapshots
    );
    // Newest first: [0] = post-turn, [1] = pre-turn.
    let post_snap = &snap_list.snapshots[0];
    let pre_snap = &snap_list.snapshots[1];
    assert_eq!(post_snap.kind, SnapshotKind::Auto);
    assert_eq!(pre_snap.kind, SnapshotKind::Auto);
    assert_eq!(pre_snap.revision, 0);
    assert!(post_snap.revision > pre_snap.revision);
    assert!(
        pre_snap.label.contains("pre-turn"),
        "expected pre-turn snapshot label, got: {}",
        pre_snap.label
    );
    assert!(
        post_snap.label.contains("post-turn"),
        "expected post-turn snapshot label, got: {}",
        post_snap.label
    );

    // Also confirm ProjectEngine sees the exact same .zonda/history.db snapshots directly on disk.
    let direct_engine = ProjectEngine::open(&canonical_project).expect("open ProjectEngine");
    let direct_snaps = direct_engine
        .list_snapshots()
        .expect("list direct snapshots");
    assert_eq!(direct_snaps, snap_list.snapshots);

    // 1-click restore of the pre-turn snapshot MUST revert BOTH zonda.json AND docs/*.md!
    let restore_resp = client
        .restore_time_travel_snapshot(&canonical_project, &pre_snap.snapshot_id)
        .await
        .expect("restore pre-turn snapshot");
    assert!(restore_resp.revision > post_snap.revision);

    let restored_zonda_json = fs::read(&zonda_json_path).expect("read restored zonda.json");
    assert_eq!(
        restored_zonda_json, pre_turn_zonda_json,
        "restoring pre-turn snapshot must revert zonda.json byte-for-byte"
    );
    let restored_caption = fs::read_to_string(&caption_path).expect("read restored caption.md");
    assert_eq!(
        restored_caption, pre_turn_caption,
        "restoring pre-turn snapshot must revert docs/caption.md byte-for-byte"
    );
    assert!(
        !notes_path.exists(),
        "restoring pre-turn snapshot must remove Copy Docs newly created during the AI turn"
    );
    assert_eq!(
        sha256_file(&external_source).expect("source sha after restore"),
        initial_source_sha,
        "source media must remain completely untouched"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_mcp_requests_reject_missing_invalid_token_foreign_origin_spoofed_host_and_traversal()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, _) = seed_project_with_copy_doc_and_transcript(&tmp, "adv-mcp");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let valid_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    }))
    .expect("serialize");

    // 1. Missing Authorization header -> 401 Unauthorized.
    let no_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &no_auth);
    assert_eq!(status, 401, "missing bearer token on /v1/mcp must return 401");

    // 2. Invalid bearer token -> 401 Unauthorized.
    let bad_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token-0000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &bad_auth);
    assert_eq!(status, 401, "invalid bearer token on /v1/mcp must return 401");

    // 3. Foreign Origin header -> 403 Forbidden (even with valid bearer token).
    let foreign_origin = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &foreign_origin);
    assert_eq!(status, 403, "foreign Origin on /v1/mcp must return 403");

    // 4. Spoofed Host header (DNS rebinding) -> 403 Forbidden (even with valid bearer token).
    let spoofed_host = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &spoofed_host);
    assert_eq!(status, 403, "spoofed Host on /v1/mcp must return 403");

    // 5. Path traversal in inspect_copy_docs, inspect_transcript, and dispatch_transaction must be rejected.
    let outside_secret = tmp.path().join("outside-secret.md");
    fs::write(&outside_secret, "TOP SECRET OUTSIDE PROJECT").expect("write outside file");

    let (status, trav_copy) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_COPY_DOCS,
                "arguments": {
                    "project_dir": project_str,
                    "path": "docs/../../outside-secret.md"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        trav_copy["result"]["isError"], true,
        "traversal Copy Doc path must return MCP tool error"
    );

    let (status, trav_transcript) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_TRANSCRIPT,
                "arguments": {
                    "project_dir": project_str,
                    "path": "assets/../../outside-secret.md"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        trav_transcript["result"]["isError"], true,
        "traversal transcript path must return MCP tool error"
    );

    let (status, trav_tx) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": project_str,
                    "transaction": {
                        "label": "Escape attempt",
                        "commands": [
                            {
                                "type": "upsert_copy_doc",
                                "path": "docs/../../outside-secret.md",
                                "content": "OVERWRITTEN"
                            }
                        ]
                    }
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        trav_tx["result"]["isError"], true,
        "traversal UpsertCopyDoc transaction must be rejected"
    );
    assert_eq!(
        fs::read_to_string(&outside_secret).expect("read outside file"),
        "TOP SECRET OUTSIDE PROJECT",
        "outside file must remain completely untouched"
    );

    // 6. Deep JSON nesting attack on /v1/mcp is rejected cleanly before deserialization.
    let mut deep = String::new();
    for _ in 0..80 {
        deep.push('[');
    }
    deep.push('0');
    for _ in 0..80 {
        deep.push(']');
    }
    let deep_body = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":{{\"name\":\"inspect_project\",\"arguments\":{{\"nested\":{deep}}}}}}}"
    );
    let deep_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{deep_body}",
        deep_body.len()
    );
    let (deep_status, _, _) = send_raw_http(port, &deep_req);
    assert_eq!(
        deep_status, 400,
        "deeply nested JSON on /v1/mcp must be rejected with 400 Bad Request"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
