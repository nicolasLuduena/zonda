//! Frozen acceptance tests for Issue #116 (AI6: Agent-native Project lifecycle MCP tools):
//! - `list_projects`: newest-first metadata from `ProjectRegistry`, optional `project_dir`,
//!   `additionalProperties: false`, never reads Project contents or Copy Docs of other Projects.
//! - `create_project`: creates strictly inside daemon's default Projects root via
//!   `init_project_in_root` with `zonda-doc` name validation, no arbitrary path argument,
//!   records in `ProjectRegistry`, opens daemon session, broadcasts `ProjectsListUpdated`.
//! - `open_project`: canonicalizes and validates existing real Zonda Project with traversal,
//!   symlink, and format guards; opens/caches session and records in `ProjectRegistry`.
//! - `switch_project`: validates target (registered or valid existing Zonda Project), opens
//!   session, broadcasts `WsServerMessage::SwitchProjectRequested { project_dir }` +
//!   `WsServerMessage::ProjectsListUpdated` even to WS clients filtered to another project;
//!   leaves originating chat thread bound to its original Project.
//! - `delete_project`: refuses own bound Project/thread, active chat turn/ACP session/export job,
//!   unregistered Projects, `confirm_title` mismatch, traversal, and symlinks; atomically moves
//!   Project into `<config_dir>/trash/...` (recoverable with intact `zonda.json`), removes from
//!   `ProjectRegistry`, tears down idle daemon session, broadcasts `ProjectsListUpdated`.
//! - Security regressions: session-scoped MCP tokens bound to Project A cannot call project-scoped
//!   tools against Project B after listing/creating/opening/switching; invalid `Host`, foreign
//!   `Origin`, and missing/invalid bearer tokens fail with 403/401.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_CREATE_PROJECT, MCP_TOOL_DELETE_PROJECT,
    MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_COPY_DOCS, MCP_TOOL_INSPECT_PROJECT,
    MCP_TOOL_LIST_PROJECTS, MCP_TOOL_OPEN_PROJECT, MCP_TOOL_SWITCH_PROJECT, McpServerConfig,
    McpTransport, StopReason, ZONDA_MCP_TOOL_NAMES, find_mock_acp_binary,
};
use zonda_doc::{
    PROJECT_FILE_NAME, init_project_in_dir, load_project_dir, write_copy_doc_atomic,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, ProjectRegistry,
    WsEventStream, WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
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
            .expect("build zonda-mock-acp binary");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
    })
    .clone()
}

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .expect("read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    (status, head.to_string(), body.to_string())
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, response_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&response_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {response_body}")
    });
    (status, parsed)
}

fn mcp_call(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let id = NEXT_MCP_ID.fetch_add(1, Ordering::Relaxed);
    let (status, response) = post_mcp_json(
        port,
        token,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    );
    assert_eq!(status, 200, "MCP call `{name}` HTTP status must be 200");
    response
}

fn mcp_ok_full(port: u16, token: &str, name: &str, arguments: Value) -> (Value, String) {
    let response = mcp_call(port, token, name, arguments);
    assert!(
        response.get("error").is_none(),
        "MCP call `{name}` returned JSON-RPC error: {response}"
    );
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("MCP call `{name}` missing result: {response}"));
    assert_eq!(
        result.get("isError").and_then(Value::as_bool),
        Some(false),
        "MCP call `{name}` returned tool error: {result}"
    );
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let structured = result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("MCP call `{name}` missing structuredContent: {result}"));
    (structured, text)
}

fn mcp_ok(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    mcp_ok_full(port, token, name, arguments).0
}

fn assert_mcp_rejected(port: u16, token: &str, name: &str, arguments: Value, what: &str) {
    let response = mcp_call(port, token, name, arguments);
    let rejected = response.get("error").is_some()
        || response
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        rejected,
        "{what} must be rejected by MCP tool `{name}`, got: {response}"
    );
}

fn value_contains_string(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s.contains(needle),
        Value::Array(arr) => arr.iter().any(|v| value_contains_string(v, needle)),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(needle) || value_contains_string(v, needle)),
        _ => false,
    }
}

async fn wait_for_projects_list_updated(ws: &mut WsEventStream, label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for WsServerMessage::ProjectsListUpdated ({label})"
        );
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for ProjectsListUpdated ({label})"))
            .expect("WS closed before ProjectsListUpdated")
            .expect("WS decode");
        if matches!(msg, WsServerMessage::ProjectsListUpdated) {
            return;
        }
    }
}

async fn wait_for_switch_and_list_updated(
    ws: &mut WsEventStream,
    expected_project_dir: &str,
    label: &str,
) {
    let mut saw_switch = false;
    let mut saw_list_updated = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !(saw_switch && saw_list_updated) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for switch+list events ({label}): saw_switch={saw_switch}, saw_list_updated={saw_list_updated}"
        );
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for switch+list ({label})"))
            .expect("WS closed early")
            .expect("WS decode");
        match msg {
            WsServerMessage::SwitchProjectRequested { project_dir }
                if project_dir == expected_project_dir =>
            {
                saw_switch = true;
            }
            WsServerMessage::ProjectsListUpdated => {
                saw_list_updated = true;
            }
            _ => {}
        }
    }
}

async fn wait_for_persisted_turn(
    client: &DaemonClient,
    project_dir: &Path,
    thread_id: &str,
) -> zonda_acp::ChatThread {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let thread = client
            .get_chat_thread(project_dir, thread_id)
            .await
            .expect("get chat thread")
            .thread;
        if !thread.turns.is_empty()
            && thread
                .turns
                .iter()
                .all(|turn| turn.status != zonda_acp::TurnStatus::Running)
        {
            return thread;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for persisted turn in `{thread_id}`"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_for_chat_turn(
    ws: &mut WsEventStream,
    project_dir: &str,
    thread_id: &str,
    turn_id: &str,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for chat turn `{turn_id}` on `{thread_id}`; events={events:?}"
        );
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("timed out waiting for WS turn message")
            .expect("WS closed before turn finished")
            .expect("WS decode");
        if let WsServerMessage::AgentEvent {
            project_dir: dir,
            thread_id: tid,
            turn_id: turn,
            event,
            ..
        } = msg
            && dir == project_dir
            && tid == thread_id
            && turn == turn_id
        {
            let done = matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if done {
                return events;
            }
        }
    }
}

#[test]
fn ws_server_message_project_lifecycle_variants_round_trip_and_deny_unknown_fields() {
    let switch = WsServerMessage::SwitchProjectRequested {
        project_dir: "/tmp/zonda-proj-b".to_string(),
    };
    let switch_json = serde_json::to_value(&switch).expect("serialize SwitchProjectRequested");
    assert_eq!(switch_json["type"], "switch_project_requested");
    assert_eq!(switch_json["project_dir"], "/tmp/zonda-proj-b");
    let decoded: WsServerMessage =
        serde_json::from_value(switch_json).expect("deserialize SwitchProjectRequested");
    assert_eq!(decoded, switch);
    assert!(
        serde_json::from_value::<WsServerMessage>(json!({
            "type": "switch_project_requested",
            "project_dir": "/tmp/zonda-proj-b",
            "extra": true
        }))
        .is_err(),
        "SwitchProjectRequested must deny unknown fields"
    );

    let updated = WsServerMessage::ProjectsListUpdated;
    let updated_json = serde_json::to_value(&updated).expect("serialize ProjectsListUpdated");
    assert_eq!(updated_json["type"], "projects_list_updated");
    let decoded: WsServerMessage =
        serde_json::from_value(updated_json).expect("deserialize ProjectsListUpdated");
    assert_eq!(decoded, updated);
    assert!(
        serde_json::from_value::<WsServerMessage>(json!({
            "type": "projects_list_updated",
            "unexpected": 1
        }))
        .is_err(),
        "ProjectsListUpdated must deny unknown fields"
    );
}

#[tokio::test]
async fn mcp_project_lifecycle_list_create_open_switch_and_trash_delete() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");
    let canonical_projects_root = fs::canonicalize(&projects_dir).expect("canonical projects_dir");
    let canonical_config_dir = fs::canonicalize(&config_dir).expect("canonical config_dir");

    let (project_a, _) = init_project_in_dir(
        &projects_dir.join("project-a"),
        "Project Alpha",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project A");
    let project_a_str = project_a.to_string_lossy().into_owned();

    // External project outside default Projects root with a sensitive Copy Doc.
    let (external_proj, _) = init_project_in_dir(
        &tmp.path().join("external").join("client-studio"),
        "External Studio",
        "2026-12-19T10:01:00Z",
    )
    .expect("init external project");
    write_copy_doc_atomic(
        &external_proj,
        "docs/secret.md",
        "# Secret\n\nSUPER_SECRET_COPY_DOC_BODY\n",
    )
    .expect("write secret copy doc");
    let external_proj_str = external_proj.to_string_lossy().into_owned();

    // Unregistered but valid Zonda Project on disk (to verify switch_project accepts valid existing Projects).
    let (unregistered_valid, _) = init_project_in_dir(
        &tmp.path().join("external").join("unregistered-valid"),
        "Unregistered Valid",
        "2026-12-19T10:02:00Z",
    )
    .expect("init unregistered valid project");
    let unregistered_valid_str = unregistered_valid.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Register Project A first so WS filtered client can subscribe strictly to Project A.
    let _ = client
        .open_project(&project_a, Some(&config_dir))
        .await
        .expect("open project A");

    let mut ws_all = client.connect_ws(None).await.expect("connect unfiltered ws");
    assert!(matches!(
        ws_all.next_message().await.expect("hello all").expect("decode"),
        WsServerMessage::Hello { .. }
    ));
    let mut ws_filtered_a = client
        .connect_ws(Some(&project_a))
        .await
        .expect("connect ws filtered to Project A");
    assert!(matches!(
        ws_filtered_a
            .next_message()
            .await
            .expect("hello filtered")
            .expect("decode"),
        WsServerMessage::Hello { .. }
    ));

    // 1. tools/list advertises all 35 tools with strict create_project schema (no path args).
    let (status, tools_resp) = post_mcp_json(
        port,
        &token,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    );
    assert_eq!(status, 200);
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let tool_names: Vec<&str> = tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(tool_names, ZONDA_MCP_TOOL_NAMES);
    let create_tool = tools
        .iter()
        .find(|t| t["name"] == MCP_TOOL_CREATE_PROJECT)
        .expect("create_project descriptor");
    assert_eq!(create_tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(create_tool["inputSchema"]["required"], json!(["name"]));
    let create_props = create_tool["inputSchema"]["properties"]
        .as_object()
        .expect("create_project properties");
    for forbidden in ["project_dir", "dir", "path", "projects_dir"] {
        assert!(
            !create_props.contains_key(forbidden),
            "create_project must NOT expose `{forbidden}` argument"
        );
    }

    // 2. create_project creates strictly inside daemon's default Projects root, records in registry,
    //    opens daemon session, and broadcasts ProjectsListUpdated to all WS clients.
    let created = mcp_ok(
        port,
        &token,
        MCP_TOOL_CREATE_PROJECT,
        json!({ "name": "Campaign Beta" }),
    );
    let created_dir_str = created["project_dir"]
        .as_str()
        .expect("created project_dir")
        .to_string();
    let created_dir = PathBuf::from(&created_dir_str);
    assert_eq!(created["title"], "Campaign Beta");
    assert_eq!(created["revision"], 0);
    assert!(
        created_dir.starts_with(&canonical_projects_root),
        "created project must stay strictly inside default projects root `{}`: got `{}`",
        canonical_projects_root.display(),
        created_dir.display()
    );
    let (_, loaded_created) = load_project_dir(&created_dir).expect("load created zonda.json");
    assert_eq!(loaded_created.title, "Campaign Beta");
    // Session was opened in daemon.
    let snap = client
        .snapshot(&created_dir)
        .await
        .expect("snapshot created project session");
    assert_eq!(snap.revision, 0);
    assert_eq!(snap.project.title, "Campaign Beta");

    wait_for_projects_list_updated(&mut ws_all, "create_project ws_all").await;
    wait_for_projects_list_updated(&mut ws_filtered_a, "create_project ws_filtered_a").await;

    // 3. open_project canonicalizes, validates, opens session, and records External Studio.
    let opened = mcp_ok(
        port,
        &token,
        MCP_TOOL_OPEN_PROJECT,
        json!({ "project_dir": external_proj_str }),
    );
    assert_eq!(opened["project_dir"], external_proj_str);
    assert_eq!(opened["title"], "External Studio");
    assert_eq!(opened["revision"], 0);
    // Drain any optional ProjectsListUpdated emitted on open_project so subsequent WS assertions
    // strictly observe the events triggered by switch_project and delete_project.
    while tokio::time::timeout(Duration::from_millis(50), ws_all.next_message())
        .await
        .is_ok()
    {}
    while tokio::time::timeout(Duration::from_millis(50), ws_filtered_a.next_message())
        .await
        .is_ok()
    {}

    // 4. list_projects returns newest-first metadata ONLY (never reads Copy Docs / Project contents).
    let listed = mcp_ok(port, &token, MCP_TOOL_LIST_PROJECTS, json!({}));
    assert!(
        !value_contains_string(&listed, "SUPER_SECRET_COPY_DOC_BODY"),
        "list_projects must return metadata only and never read Copy Docs: {listed}"
    );
    assert!(
        !value_contains_string(&listed, "docs/secret.md"),
        "list_projects must not expose Copy Doc paths: {listed}"
    );
    let projects = listed["projects"].as_array().expect("projects array");
    assert_eq!(projects.len(), 3, "expected 3 registered projects: {listed}");
    let titles: Vec<&str> = projects
        .iter()
        .map(|p| p["title"].as_str().expect("project title"))
        .collect();
    assert_eq!(titles, vec!["External Studio", "Campaign Beta", "Project Alpha"]);
    for entry in projects {
        let obj = entry.as_object().expect("project entry object");
        assert!(obj.get("project_dir").and_then(Value::as_str).is_some());
        assert!(obj.get("title").and_then(Value::as_str).is_some());
        assert!(
            obj.get("last_opened")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        );
        assert!(obj.get("project").is_none(), "metadata only: {entry}");
        assert!(obj.get("copy_docs").is_none(), "metadata only: {entry}");
    }
    // Optional project_dir is accepted on list_projects, while unknown fields are rejected.
    let listed_with_dir = mcp_ok(
        port,
        &token,
        MCP_TOOL_LIST_PROJECTS,
        json!({ "project_dir": project_a_str }),
    );
    assert_eq!(listed_with_dir["projects"].as_array().map(Vec::len), Some(3));
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_LIST_PROJECTS,
        json!({ "unexpected": true }),
        "unknown property on list_projects",
    );

    // 5. switch_project works for a registered Project AND broadcasts SwitchProjectRequested +
    //    ProjectsListUpdated even to WS clients filtered to Project A.
    let (switched, switch_text) = mcp_ok_full(
        port,
        &token,
        MCP_TOOL_SWITCH_PROJECT,
        json!({ "project_dir": created_dir_str }),
    );
    assert_eq!(switched["project_dir"], created_dir_str);
    assert_eq!(switched["title"], "Campaign Beta");
    assert_eq!(switched["revision"], 0);
    let combined_switch_info = format!("{switch_text} {switched}").to_ascii_lowercase();
    assert!(
        combined_switch_info.contains("switch")
            && (combined_switch_info.contains("chat")
                || combined_switch_info.contains("thread")
                || combined_switch_info.contains("token")),
        "switch_project response must explain UI switching and chat/token scoping: text=`{switch_text}`, structured=`{switched}`"
    );
    wait_for_switch_and_list_updated(&mut ws_all, &created_dir_str, "switch registered ws_all")
        .await;
    wait_for_switch_and_list_updated(
        &mut ws_filtered_a,
        &created_dir_str,
        "switch registered ws_filtered_a",
    )
    .await;

    // switch_project also accepts a valid existing unregistered Zonda Project accepted by open_project.
    let switched_unreg = mcp_ok(
        port,
        &token,
        MCP_TOOL_SWITCH_PROJECT,
        json!({ "project_dir": unregistered_valid_str }),
    );
    assert_eq!(switched_unreg["project_dir"], unregistered_valid_str);
    assert_eq!(switched_unreg["title"], "Unregistered Valid");
    wait_for_switch_and_list_updated(
        &mut ws_all,
        &unregistered_valid_str,
        "switch unregistered ws_all",
    )
    .await;
    wait_for_switch_and_list_updated(
        &mut ws_filtered_a,
        &unregistered_valid_str,
        "switch unregistered ws_filtered_a",
    )
    .await;

    // 6. delete_project atomically moves Project into <config_dir>/trash/..., removes from
    //    ProjectRegistry, tears down idle daemon session, and broadcasts ProjectsListUpdated.
    let deleted = mcp_ok(
        port,
        &token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": created_dir_str,
            "confirm_title": "Campaign Beta"
        }),
    );
    assert_eq!(deleted["project_dir"], created_dir_str);
    assert_eq!(deleted["title"], "Campaign Beta");
    let trashed_to = PathBuf::from(deleted["trashed_to"].as_str().expect("trashed_to string"));
    assert!(
        !created_dir.exists(),
        "original project directory must be moved away from `{}`",
        created_dir.display()
    );
    assert!(
        trashed_to.is_dir(),
        "trashed project directory must exist at `{}`",
        trashed_to.display()
    );
    let canonical_trash_root =
        fs::canonicalize(canonical_config_dir.join("trash")).expect("canonical trash root");
    let canonical_trashed = fs::canonicalize(&trashed_to).expect("canonical trashed_to");
    assert!(
        canonical_trashed.starts_with(&canonical_trash_root),
        "trashed project `{}` must live under `{}`",
        canonical_trashed.display(),
        canonical_trash_root.display()
    );
    let (_, recovered) =
        load_project_dir(&canonical_trashed).expect("trashed project must remain recoverable");
    assert_eq!(recovered.title, "Campaign Beta");

    wait_for_projects_list_updated(&mut ws_all, "delete_project ws_all").await;
    wait_for_projects_list_updated(&mut ws_filtered_a, "delete_project ws_filtered_a").await;

    let reg_after = ProjectRegistry::load(&config_dir).expect("load registry after delete");
    assert!(
        reg_after.projects.iter().all(|e| e.path != created_dir_str),
        "deleted project must be removed from ProjectRegistry: {reg_after:?}"
    );
    let listed_after = mcp_ok(port, &token, MCP_TOOL_LIST_PROJECTS, json!({}));
    assert!(
        !value_contains_string(&listed_after, &created_dir_str),
        "deleted project must not appear in list_projects: {listed_after}"
    );
    assert!(
        client.snapshot(&created_dir).await.is_err(),
        "daemon session for deleted project must be torn down"
    );

    ws_all.close().await.expect("close ws_all");
    ws_filtered_a.close().await.expect("close ws_filtered_a");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn mcp_project_lifecycle_adversarial_validation_symlinks_traversal_and_delete_guards() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (registered_proj, _) = init_project_in_dir(
        &projects_dir.join("registered-proj"),
        "Registered Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init registered project");
    let registered_str = registered_proj.to_string_lossy().into_owned();

    let (unregistered_proj, _) = init_project_in_dir(
        &tmp.path().join("unregistered-proj"),
        "Unregistered Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init unregistered project");
    let unregistered_str = unregistered_proj.to_string_lossy().into_owned();

    let plain_dir = tmp.path().join("not-a-project");
    fs::create_dir_all(&plain_dir).expect("mkdir plain dir");

    let corrupt_dir = tmp.path().join("corrupt-project");
    fs::create_dir_all(&corrupt_dir).expect("mkdir corrupt dir");
    fs::write(corrupt_dir.join(PROJECT_FILE_NAME), "{ not valid json").expect("write corrupt json");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let _ = client
        .open_project(&registered_proj, Some(&config_dir))
        .await
        .expect("register project");

    // 1. create_project rejects arbitrary path fields and invalid names without creating files outside root.
    for bad_args in [
        json!({ "name": "Ok Name", "project_dir": tmp.path().join("escape").to_string_lossy() }),
        json!({ "name": "Ok Name", "dir": tmp.path().join("escape").to_string_lossy() }),
        json!({ "name": "Ok Name", "path": tmp.path().join("escape").to_string_lossy() }),
        json!({ "name": "Ok Name", "projects_dir": tmp.path().join("escape").to_string_lossy() }),
        json!({ "name": "" }),
        json!({ "name": "   " }),
        json!({ "name": "../escape" }),
        json!({ "name": "nested/slash" }),
        json!({ "name": "bad\0nul" }),
    ] {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_CREATE_PROJECT,
            bad_args,
            "invalid create_project args",
        );
    }
    assert!(
        !tmp.path().join("escape").exists(),
        "rejected create_project must never create directories outside default root"
    );

    // 2. open_project and switch_project reject non-Projects, missing/corrupt zonda.json, traversal, and symlinks.
    let mut bad_paths = vec![
        tmp.path().join("does-not-exist").to_string_lossy().into_owned(),
        plain_dir.to_string_lossy().into_owned(),
        corrupt_dir.to_string_lossy().into_owned(),
        "../registered-proj".to_string(),
        format!("{registered_str}/../registered-proj"),
    ];

    #[cfg(unix)]
    let symlink_proj = {
        let link = tmp.path().join("symlink-to-registered");
        std::os::unix::fs::symlink(&registered_proj, &link).expect("create project dir symlink");
        bad_paths.push(link.to_string_lossy().into_owned());

        let symlink_manifest_dir = tmp.path().join("symlink-manifest-project");
        fs::create_dir_all(&symlink_manifest_dir).expect("mkdir symlink-manifest-project");
        std::os::unix::fs::symlink(
            registered_proj.join(PROJECT_FILE_NAME),
            symlink_manifest_dir.join(PROJECT_FILE_NAME),
        )
        .expect("create zonda.json symlink");
        bad_paths.push(symlink_manifest_dir.to_string_lossy().into_owned());
        link
    };

    let mut ws = client.connect_ws(None).await.expect("connect ws");
    assert!(matches!(
        ws.next_message().await.expect("hello").expect("decode"),
        WsServerMessage::Hello { .. }
    ));

    for bad_path in &bad_paths {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_OPEN_PROJECT,
            json!({ "project_dir": bad_path }),
            &format!("open_project with `{bad_path}`"),
        );
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_SWITCH_PROJECT,
            json!({ "project_dir": bad_path }),
            &format!("switch_project with `{bad_path}`"),
        );
    }
    // No SwitchProjectRequested broadcast may be emitted for rejected switch_project calls.
    let unexpected = tokio::time::timeout(Duration::from_millis(250), ws.next_message()).await;
    assert!(
        unexpected.is_err(),
        "rejected switch_project must not broadcast WS events, got: {unexpected:?}"
    );

    // 3. delete_project refuses unregistered Projects, wrong confirm_title, traversal, and symlinks
    //    without touching disk.
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": unregistered_str,
            "confirm_title": "Unregistered Studio"
        }),
        "delete_project on unregistered Project",
    );
    assert!(
        unregistered_proj.join(PROJECT_FILE_NAME).is_file(),
        "unregistered Project must remain untouched on disk"
    );

    for bad_title in ["", "registered studio", "Registered", "Wrong Title"] {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_DELETE_PROJECT,
            json!({
                "project_dir": registered_str,
                "confirm_title": bad_title
            }),
            &format!("delete_project with mismatched confirm_title `{bad_title}`"),
        );
    }
    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": format!("{registered_str}/../registered-proj"),
            "confirm_title": "Registered Studio"
        }),
        "delete_project with traversal path",
    );
    #[cfg(unix)]
    {
        assert_mcp_rejected(
            port,
            &token,
            MCP_TOOL_DELETE_PROJECT,
            json!({
                "project_dir": symlink_proj.to_string_lossy(),
                "confirm_title": "Registered Studio"
            }),
            "delete_project with symlinked project_dir",
        );
        assert!(
            symlink_proj.symlink_metadata().is_ok(),
            "rejected symlink delete must not remove symlink"
        );
    }
    assert!(
        registered_proj.join(PROJECT_FILE_NAME).is_file(),
        "registered Project must remain intact after all rejected deletes"
    );

    // 4. delete_project refuses while target Project has an active ACP chat turn/session,
    //    then succeeds once cancelled and closed.
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: registered_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("active-guard-thread".to_string()),
            title: Some("Active Turn Guard".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec!["--delay-ms".to_string(), "15000".to_string()]),
        })
        .await
        .expect("start slow chat thread");
    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: registered_str.clone(),
            thread_id: "active-guard-thread".to_string(),
            prompt: "[slow] Hold active turn for delete guard test".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send slow chat prompt");

    // Wait until the slow turn has emitted its initial MessageChunk so it is guaranteed in-flight.
    let chunk_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = chunk_deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for slow turn start chunk");
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("slow chunk timeout")
            .expect("WS closed")
            .expect("WS decode");
        if let WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            event: AgentEvent::MessageChunk { .. },
            ..
        } = msg
            && project_dir == registered_str
            && thread_id == "active-guard-thread"
            && turn_id == prompt.turn_id
        {
            break;
        }
    }

    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": registered_str,
            "confirm_title": "Registered Studio"
        }),
        "delete_project while ACP chat turn is active",
    );
    assert!(
        registered_proj.join(PROJECT_FILE_NAME).is_file(),
        "project with active chat turn must remain intact"
    );

    // Cancel the in-flight turn and close the live ACP session so the Project becomes idle.
    let _ = client
        .cancel_chat_turn(&registered_proj, "active-guard-thread")
        .await
        .expect("cancel slow turn");
    let _ = wait_for_persisted_turn(&client, &registered_proj, "active-guard-thread").await;
    let _ = client
        .close_chat_thread(&registered_proj, "active-guard-thread")
        .await
        .expect("close chat thread");

    let deleted = mcp_ok(
        port,
        &token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": registered_str,
            "confirm_title": "Registered Studio"
        }),
    );
    assert_eq!(deleted["title"], "Registered Studio");
    assert!(!registered_proj.exists());
    let trashed = PathBuf::from(deleted["trashed_to"].as_str().expect("trashed_to"));
    assert!(load_project_dir(&trashed).is_ok());

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn mcp_session_scoped_acp_lifecycle_and_security_regressions() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (project_a, _) = init_project_in_dir(
        &projects_dir.join("origin-studio"),
        "Origin Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project A");
    let (project_b, _) = init_project_in_dir(
        &projects_dir.join("target-studio"),
        "Target Studio",
        "2026-12-19T10:01:00Z",
    )
    .expect("init project B");
    write_copy_doc_atomic(
        &project_b,
        "docs/b-secret.md",
        "# Secret B\n\nCONFIDENTIAL_PROJECT_B_CONTENT\n",
    )
    .expect("write project B secret copy doc");
    let project_a_str = project_a.to_string_lossy().into_owned();
    let project_b_str = project_b.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let daemon_token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let _ = client
        .open_project(&project_a, Some(&config_dir))
        .await
        .expect("register A");
    let _ = client
        .open_project(&project_b, Some(&config_dir))
        .await
        .expect("register B");

    let mut ws_a = client
        .connect_ws(Some(&project_a))
        .await
        .expect("connect ws filtered to A");
    assert!(matches!(
        ws_a.next_message().await.expect("hello").expect("decode"),
        WsServerMessage::Hello { .. }
    ));

    // 1. Scripted mock ACP turn on Project A exercises list -> create -> open -> switch.
    let lifecycle_script_path = tmp.path().join("lifecycle_script.json");
    let lifecycle_script = json!({
        "steps": [
            {
                "id": "list",
                "title": "List Projects",
                "kind": "read",
                "tool": MCP_TOOL_LIST_PROJECTS,
                "arguments": {}
            },
            {
                "id": "create",
                "title": "Create Project",
                "kind": "edit",
                "tool": MCP_TOOL_CREATE_PROJECT,
                "arguments": { "name": "ACP Created Project" }
            },
            {
                "id": "open",
                "title": "Open Target Project",
                "kind": "read",
                "tool": MCP_TOOL_OPEN_PROJECT,
                "arguments": { "project_dir": project_b_str }
            },
            {
                "id": "switch",
                "title": "Switch To Target Project",
                "kind": "edit",
                "tool": MCP_TOOL_SWITCH_PROJECT,
                "arguments": { "project_dir": project_b_str }
            }
        ]
    });
    fs::write(
        &lifecycle_script_path,
        serde_json::to_string_pretty(&lifecycle_script).expect("serialize script"),
    )
    .expect("write lifecycle script");

    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("lifecycle-thread-a".to_string()),
            title: Some("Lifecycle Script".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                lifecycle_script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start scripted lifecycle thread");
    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "lifecycle-thread-a".to_string(),
            prompt: "[mcp-script] Manage projects".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send lifecycle prompt");

    let mut saw_switch_event = false;
    let mut saw_list_event = false;
    let mut turn_completed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    while !(turn_completed && saw_switch_event && saw_list_event) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for scripted lifecycle turn; done={turn_completed}, switch={saw_switch_event}, list={saw_list_event}"
        );
        let msg = tokio::time::timeout(remaining, ws_a.next_message())
            .await
            .expect("ws timeout")
            .expect("ws closed")
            .expect("ws decode");
        match msg {
            WsServerMessage::SwitchProjectRequested { project_dir }
                if project_dir == project_b_str =>
            {
                saw_switch_event = true;
            }
            WsServerMessage::ProjectsListUpdated => {
                saw_list_event = true;
            }
            WsServerMessage::AgentEvent {
                project_dir,
                thread_id,
                turn_id,
                event,
                ..
            } if project_dir == project_a_str
                && thread_id == "lifecycle-thread-a"
                && turn_id == prompt.turn_id =>
            {
                match event {
                    AgentEvent::TurnCompleted {
                        stop_reason: StopReason::EndTurn,
                    } => turn_completed = true,
                    AgentEvent::TurnFailed { error } => {
                        panic!("scripted lifecycle turn unexpectedly failed: {error}");
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // Originating chat thread stays persisted under Project A (not rebound to Project B).
    let thread_a = client
        .get_chat_thread(&project_a, "lifecycle-thread-a")
        .await
        .expect("thread stays on Project A")
        .thread;
    assert_eq!(thread_a.turns.len(), 1);
    assert_eq!(thread_a.turns[0].steps.len(), 4);
    let threads_b = client
        .list_chat_threads(&project_b)
        .await
        .expect("list threads on B")
        .threads;
    assert!(
        threads_b.is_empty(),
        "switching project must not rebind Project A's chat thread to Project B: {threads_b:?}"
    );

    // Find the ACP-created project in ProjectRegistry.
    let reg = ProjectRegistry::load(&config_dir).expect("load registry");
    let acp_created = reg
        .projects
        .iter()
        .find(|e| e.title == "ACP Created Project")
        .expect("ACP Created Project registered")
        .clone();
    let acp_created_path = PathBuf::from(&acp_created.path);
    assert!(acp_created_path.is_dir());

    // 2. Extract a session-scoped MCP token bound to Project A and verify strict scoping regressions.
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("token-echo-a".to_string()),
            title: Some("Echo Session Token".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start echo thread A");
    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "token-echo-a".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send echo prompt");
    let echo_thread = wait_for_persisted_turn(&client, &project_a, "token-echo-a").await;
    let servers: Vec<McpServerConfig> =
        serde_json::from_str(&echo_thread.turns[0].assistant_text).expect("parse mcpServers echo");
    let session_token = servers
        .iter()
        .find_map(|cfg| match &cfg.transport {
            McpTransport::Http { headers, .. } => headers
                .get("Authorization")
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(ToOwned::to_owned),
            McpTransport::Stdio { .. } => None,
        })
        .expect("session MCP bearer token");
    assert_ne!(session_token, daemon_token);

    // Session token bound to Project A can list/open/switch projects without leaking Project B Copy Docs.
    let listed = mcp_ok(port, &session_token, MCP_TOOL_LIST_PROJECTS, json!({}));
    assert!(!value_contains_string(
        &listed,
        "CONFIDENTIAL_PROJECT_B_CONTENT"
    ));
    let _ = mcp_ok(
        port,
        &session_token,
        MCP_TOOL_OPEN_PROJECT,
        json!({ "project_dir": project_b_str }),
    );
    let _ = mcp_ok(
        port,
        &session_token,
        MCP_TOOL_SWITCH_PROJECT,
        json!({ "project_dir": project_b_str }),
    );

    // Security regression: session token bound to Project A MUST STILL BE REJECTED when calling
    // project-scoped tools against Project B (or the newly created Project).
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_INSPECT_PROJECT,
        json!({ "project_dir": project_b_str }),
        "cross-project inspect_project after switch_project",
    );
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_INSPECT_COPY_DOCS,
        json!({ "project_dir": project_b_str }),
        "cross-project inspect_copy_docs after switch_project",
    );
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_b_str,
            "transaction": {
                "label": "Cross-project hijack",
                "commands": [{
                    "type": "set_project_title",
                    "title": "Hijacked B"
                }]
            }
        }),
        "cross-project dispatch_transaction after switch_project",
    );
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_INSPECT_PROJECT,
        json!({ "project_dir": acp_created.path }),
        "cross-project inspect_project on newly created project",
    );
    let (_, b_state) = load_project_dir(&project_b).expect("load project B");
    assert_eq!(b_state.title, "Target Studio");
    assert_eq!(
        client.snapshot(&project_b).await.expect("snap B").revision,
        0
    );

    // Safety guard: session token bound to Project A MUST refuse deleting its own bound Project A.
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": project_a_str,
            "confirm_title": "Origin Studio"
        }),
        "delete_project targeting MCP token's own bound Project A",
    );
    assert!(
        project_a.join(PROJECT_FILE_NAME).is_file(),
        "bound Project A must remain untouched"
    );

    // Also verify via scripted mock ACP turn that self-delete and cross-project inspect both fail the turn.
    let self_delete_script_path = tmp.path().join("self_delete_script.json");
    fs::write(
        &self_delete_script_path,
        serde_json::to_string_pretty(&json!({
            "steps": [{
                "id": "self-del",
                "title": "Attempt Self Delete",
                "kind": "edit",
                "tool": MCP_TOOL_DELETE_PROJECT,
                "arguments": { "project_dir": "$CWD", "confirm_title": "Origin Studio" }
            }]
        }))
        .expect("serialize self-delete script"),
    )
    .expect("write self-delete script");
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("self-delete-guard".to_string()),
            title: Some("Self Delete Guard".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                self_delete_script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start self-delete thread");
    let self_del_prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "self-delete-guard".to_string(),
            prompt: "[mcp-script] Try deleting own bound project".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send self-delete prompt");
    let self_del_events = wait_for_chat_turn(
        &mut ws_a,
        &project_a_str,
        "self-delete-guard",
        &self_del_prompt.turn_id,
    )
    .await;
    assert!(
        self_del_events
            .iter()
            .any(|ev| matches!(ev, AgentEvent::TurnFailed { .. })),
        "scripted self-delete on bound Project A must fail: {self_del_events:?}"
    );
    assert!(project_a.join(PROJECT_FILE_NAME).is_file());

    let cross_inspect_script_path = tmp.path().join("cross_inspect_script.json");
    fs::write(
        &cross_inspect_script_path,
        serde_json::to_string_pretty(&json!({
            "steps": [{
                "id": "cross-inspect",
                "title": "Attempt Cross-Project Inspect",
                "kind": "read",
                "tool": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": project_b_str }
            }]
        }))
        .expect("serialize cross-inspect script"),
    )
    .expect("write cross-inspect script");
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("cross-inspect-guard".to_string()),
            title: Some("Cross Inspect Guard".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                cross_inspect_script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start cross-inspect thread");
    let cross_prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "cross-inspect-guard".to_string(),
            prompt: "[mcp-script] Try inspecting Project B from Project A session".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send cross-inspect prompt");
    let cross_events = wait_for_chat_turn(
        &mut ws_a,
        &project_a_str,
        "cross-inspect-guard",
        &cross_prompt.turn_id,
    )
    .await;
    assert!(
        cross_events
            .iter()
            .any(|ev| matches!(ev, AgentEvent::TurnFailed { .. })),
        "scripted cross-project inspect_project on Project B from Project A must fail: {cross_events:?}"
    );

    // Meanwhile, the session token bound to Project A CAN trash an idle, registered OTHER project.
    let deleted_other = mcp_ok(
        port,
        &session_token,
        MCP_TOOL_DELETE_PROJECT,
        json!({
            "project_dir": acp_created.path,
            "confirm_title": "ACP Created Project"
        }),
    );
    assert_eq!(deleted_other["title"], "ACP Created Project");
    assert!(!acp_created_path.exists());
    let trashed_other = PathBuf::from(
        deleted_other["trashed_to"]
            .as_str()
            .expect("trashed_to for other project"),
    );
    assert!(load_project_dir(&trashed_other).is_ok());

    // 3. Transport security regressions: invalid Host, foreign Origin, missing/invalid token.
    let call_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 9001,
        "method": "tools/call",
        "params": {
            "name": MCP_TOOL_LIST_PROJECTS,
            "arguments": {}
        }
    }))
    .expect("serialize mcp call body");

    let bad_host_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {daemon_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_body}",
        call_body.len()
    );
    let (status, _, _) = send_raw_http(port, &bad_host_req);
    assert_eq!(status, 403, "invalid Host on /v1/mcp must return 403");

    let bad_origin_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {daemon_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_body}",
        call_body.len()
    );
    let (status, _, _) = send_raw_http(port, &bad_origin_req);
    assert_eq!(status, 403, "foreign Origin on /v1/mcp must return 403");

    let missing_auth_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_body}",
        call_body.len()
    );
    let (status, _, _) = send_raw_http(port, &missing_auth_req);
    assert_eq!(status, 401, "missing bearer token on /v1/mcp must return 401");

    let bad_auth_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer invalid-token-0000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{call_body}",
        call_body.len()
    );
    let (status, _, _) = send_raw_http(port, &bad_auth_req);
    assert_eq!(status, 401, "invalid bearer token on /v1/mcp must return 401");

    ws_a.close().await.expect("close ws_a");
    daemon.shutdown().await.expect("shutdown daemon");
}
