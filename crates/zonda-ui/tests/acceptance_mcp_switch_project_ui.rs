//! Frozen acceptance tests for Issue #116 (`zonda-ui` WebSocket & `DaemonBridge` handling):
//! - Strict serde round-trip and `deny_unknown_fields` for `WsEvent::SwitchProjectRequested`
//!   and `WsEvent::ProjectsListUpdated`.
//! - End-to-end `DaemonBridge` connected on Project A handles MCP `switch_project` for Project B
//!   with the same flow as `BridgeCommand::SwitchProject` (active mirror switch, WS reconnect,
//!   recent projects, command registry, plugins/skills catalogs) and streams subsequent live
//!   `BridgeEvent::MirrorSynced` diffs for Project B.
//! - End-to-end `DaemonBridge` handles `WsEvent::ProjectsListUpdated` on MCP `create_project`
//!   and `delete_project`, refreshing `recent_projects` without disrupting the active Project A
//!   mirror or its live WebSocket diff stream.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::init_project_in_dir;
use zonda_proto::{Command, Transaction};
use zonda_ui::daemon::{BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths, WsEvent};

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let current = std::env::current_exe().expect("current_exe");
    let target_profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target profile dir");
    let candidate = target_profile.join(if cfg!(windows) {
        "zondad.exe"
    } else {
        "zondad"
    });
    if candidate.is_file() {
        return candidate;
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let mut cmd = std::process::Command::new("cargo");
    cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
        .current_dir(root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build zondad binary");
    assert!(
        out.status.success(),
        "building zondad failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built zondad binary at {}",
        candidate.display()
    );
    candidate
}

async fn post_daemon_json(conn: &DaemonConnection, uri: &str, payload: &Value) -> (u16, Value) {
    let disc = conn.discovery();
    let stream = TcpStream::connect(("127.0.0.1", disc.port))
        .await
        .expect("connect to zondad");
    let io = TokioIo::new(stream);
    let (mut sender, conn_driver) = hyper::client::conn::http1::handshake(io)
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn_driver.await;
    });

    let body = serde_json::to_vec(payload).expect("serialize request body");
    let req = hyper::Request::builder()
        .method(hyper::Method::POST)
        .uri(uri)
        .header("host", format!("127.0.0.1:{}", disc.port))
        .header("authorization", format!("Bearer {}", disc.token))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("build request");

    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status().as_u16();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("read response body")
        .to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "expected JSON response from {uri} (HTTP {status}): {err}\nbody: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

async fn mcp_ok(conn: &DaemonConnection, tool_name: &str, arguments: Value) -> Value {
    let id = NEXT_MCP_ID.fetch_add(1, Ordering::Relaxed);
    let (status, resp) = post_daemon_json(
        conn,
        "/v1/mcp",
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments,
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "MCP `{tool_name}` HTTP status must be 200");
    assert!(
        resp.get("error").is_none(),
        "MCP `{tool_name}` returned JSON-RPC error: {resp}"
    );
    let result = resp
        .get("result")
        .unwrap_or_else(|| panic!("MCP `{tool_name}` missing result: {resp}"));
    assert_eq!(
        result.get("isError").and_then(Value::as_bool),
        Some(false),
        "MCP `{tool_name}` returned tool error: {result}"
    );
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("MCP `{tool_name}` missing structuredContent: {result}"))
}

async fn post_external_tx(conn: &DaemonConnection, project_dir: &Path, tx: &Transaction) {
    let (status, resp) = post_daemon_json(
        conn,
        "/v1/projects/tx",
        &json!({
            "project_dir": project_dir.to_string_lossy(),
            "transaction": tx,
        }),
    )
    .await;
    assert!(
        (200..300).contains(&status),
        "external /v1/projects/tx failed (HTTP {status}): {resp}"
    );
}

#[test]
fn ws_event_switch_project_requested_and_projects_list_updated_serde_and_strict_fields() {
    let switch = WsEvent::SwitchProjectRequested {
        project_dir: "/tmp/zonda-project-b".to_string(),
    };
    let switch_json = serde_json::to_value(&switch).expect("serialize SwitchProjectRequested");
    assert_eq!(switch_json["type"], "switch_project_requested");
    assert_eq!(switch_json["project_dir"], "/tmp/zonda-project-b");
    let decoded: WsEvent =
        serde_json::from_value(switch_json).expect("deserialize SwitchProjectRequested");
    assert_eq!(decoded, switch);
    assert!(
        serde_json::from_value::<WsEvent>(json!({
            "type": "switch_project_requested",
            "project_dir": "/tmp/zonda-project-b",
            "extra": true
        }))
        .is_err(),
        "WsEvent::SwitchProjectRequested must deny unknown fields"
    );
    assert!(
        serde_json::from_value::<WsEvent>(json!({
            "type": "switch_project_requested"
        }))
        .is_err(),
        "WsEvent::SwitchProjectRequested requires project_dir"
    );

    let updated = WsEvent::ProjectsListUpdated;
    let updated_json = serde_json::to_value(&updated).expect("serialize ProjectsListUpdated");
    assert_eq!(updated_json["type"], "projects_list_updated");
    let decoded: WsEvent =
        serde_json::from_value(updated_json).expect("deserialize ProjectsListUpdated");
    assert_eq!(decoded, updated);
    assert!(
        serde_json::from_value::<WsEvent>(json!({
            "type": "projects_list_updated",
            "unexpected": "nope"
        }))
        .is_err(),
        "WsEvent::ProjectsListUpdated must deny unknown fields"
    );
}

#[tokio::test]
async fn daemon_bridge_switches_active_project_on_mcp_switch_project_and_streams_live_diffs() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (project_a, _) = init_project_in_dir(
        &projects_dir.join("ui-origin"),
        "UI Origin Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init Project A");
    let (project_b, _) = init_project_in_dir(
        &projects_dir.join("ui-target"),
        "UI Target Studio",
        "2026-12-19T10:01:00Z",
    )
    .expect("init Project B");
    let project_b_str = project_b.to_string_lossy().into_owned();

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let (bridge, initial) = DaemonBridge::start(paths, Some(project_a.clone()), Duration::from_secs(6));
    match initial {
        Some(BridgeEvent::Connected {
            active_mirror: Some(mirror),
            ws_live: true,
            ..
        }) => {
            assert_eq!(mirror.project_dir(), project_a.as_path());
            assert_eq!(mirror.project().title, "UI Origin Studio");
        }
        other => panic!("expected initial Connected on Project A with ws_live=true, got {other:?}"),
    }

    let ext_conn = DaemonConnection::connect_existing(&runtime_dir)
        .await
        .expect("connect existing zondad");

    // Trigger MCP switch_project to Project B while UI bridge is viewing Project A.
    let switched = mcp_ok(
        &ext_conn,
        "switch_project",
        json!({ "project_dir": project_b_str }),
    )
    .await;
    assert_eq!(switched["project_dir"], project_b_str);
    assert_eq!(switched["title"], "UI Target Studio");

    // DaemonBridge must handle WsEvent::SwitchProjectRequested with the full SwitchProject flow.
    let mut switched_event = None;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror: Some(mirror),
                ws_live,
                command_registry,
                plugins_catalog,
                skills_catalog,
                ..
            } = ev
                && mirror.project_dir() == project_b.as_path()
            {
                switched_event = Some((
                    recent_projects,
                    mirror,
                    ws_live,
                    command_registry,
                    plugins_catalog,
                    skills_catalog,
                ));
                break;
            }
        }
        if switched_event.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (recent_projects, mirror_b, ws_live, command_registry, plugins_catalog, skills_catalog) =
        switched_event.expect("DaemonBridge must emit ProjectsUpdated switching active_mirror to Project B");
    assert!(ws_live, "switched Project B must have a live reconnected WS");
    assert_eq!(mirror_b.project().title, "UI Target Studio");
    assert_eq!(
        recent_projects.first().map(|e| e.path.as_str()),
        Some(project_b_str.as_str()),
        "Project B must be at top of recent_projects: {recent_projects:?}"
    );
    assert!(
        command_registry.is_some(),
        "ProjectsUpdated on switch_project must refresh command_registry"
    );
    assert!(
        plugins_catalog.is_some(),
        "ProjectsUpdated on switch_project must refresh plugins_catalog"
    );
    assert!(
        skills_catalog.is_some(),
        "ProjectsUpdated on switch_project must refresh skills_catalog"
    );

    // Subsequent transactions on Project B must stream live MirrorSynced diffs over the reconnected WS.
    let mut updated_doc = mirror_b.project().clone();
    updated_doc.title = "UI Target Studio Rev 1".to_string();
    let tx = Transaction::new(
        "post-switch-rename",
        vec![Command::RestoreDocument {
            document: Box::new(updated_doc),
            copy_docs: std::collections::BTreeMap::new(),
        }],
    )
    .expect("build post-switch tx");
    post_external_tx(&ext_conn, &project_b, &tx).await;

    let mut synced_b = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced {
                mirror,
                ws_live: true,
                ..
            } = ev
                && mirror.project_dir() == project_b.as_path()
                && mirror.revision() == 1
            {
                synced_b = Some(mirror);
                break;
            }
        }
        if synced_b.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let synced_b = synced_b.expect("reconnected WS must stream MirrorSynced rev 1 for Project B");
    assert_eq!(synced_b.project().title, "UI Target Studio Rev 1");

    ext_conn.shutdown().await.expect("shutdown test daemon");
}

#[tokio::test]
async fn daemon_bridge_refreshes_recent_projects_on_mcp_create_and_delete_without_losing_active_mirror()
{
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (project_a, _) = init_project_in_dir(
        &projects_dir.join("active-stay"),
        "Active Stay Studio",
        "2026-12-19T10:00:00Z",
    )
    .expect("init Project A");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let (bridge, initial) = DaemonBridge::start(paths, Some(project_a.clone()), Duration::from_secs(6));
    let initial_doc = match initial {
        Some(BridgeEvent::Connected {
            active_mirror: Some(mirror),
            ws_live: true,
            ..
        }) => {
            assert_eq!(mirror.project().title, "Active Stay Studio");
            mirror.project().clone()
        }
        other => panic!("expected initial Connected on Project A, got {other:?}"),
    };

    let ext_conn = DaemonConnection::connect_existing(&runtime_dir)
        .await
        .expect("connect existing zondad");

    // 1. MCP create_project broadcasts ProjectsListUpdated -> bridge refreshes recent_projects
    //    while keeping active_mirror on Project A.
    let created = mcp_ok(
        &ext_conn,
        "create_project",
        json!({ "name": "Sidebar Created Project" }),
    )
    .await;
    let created_dir_str = created["project_dir"]
        .as_str()
        .expect("created project_dir")
        .to_string();

    let mut saw_created_in_list = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror: Some(mirror),
                ws_live,
                ..
            } = ev
                && recent_projects.iter().any(|e| e.path == created_dir_str)
            {
                assert!(ws_live, "active Project A WS must stay live");
                assert_eq!(
                    mirror.project_dir(),
                    project_a.as_path(),
                    "create_project must not switch away from active Project A"
                );
                assert_eq!(mirror.project().title, "Active Stay Studio");
                saw_created_in_list = true;
                break;
            }
        }
        if saw_created_in_list {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_created_in_list,
        "DaemonBridge must refresh recent_projects on ProjectsListUpdated after MCP create_project"
    );

    // 2. MCP delete_project broadcasts ProjectsListUpdated -> bridge removes deleted project from
    //    recent_projects while keeping active_mirror on Project A.
    let _ = mcp_ok(
        &ext_conn,
        "delete_project",
        json!({
            "project_dir": created_dir_str,
            "confirm_title": "Sidebar Created Project"
        }),
    )
    .await;

    let mut saw_deleted_removed = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror: Some(mirror),
                ws_live,
                ..
            } = ev
                && !recent_projects.iter().any(|e| e.path == created_dir_str)
            {
                assert!(ws_live, "active Project A WS must stay live after delete");
                assert_eq!(
                    mirror.project_dir(),
                    project_a.as_path(),
                    "delete_project of another project must keep active Project A mirror"
                );
                assert_eq!(mirror.project().title, "Active Stay Studio");
                saw_deleted_removed = true;
                break;
            }
        }
        if saw_deleted_removed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_deleted_removed,
        "DaemonBridge must refresh recent_projects on ProjectsListUpdated after MCP delete_project"
    );

    // 3. Project A's live WS diff stream must still work uninterrupted.
    let mut edited_a = initial_doc;
    edited_a.title = "Active Stay Studio Rev 1".to_string();
    let tx = Transaction::new(
        "active-stay-rename",
        vec![Command::RestoreDocument {
            document: Box::new(edited_a),
            copy_docs: std::collections::BTreeMap::new(),
        }],
    )
    .expect("build tx A");
    post_external_tx(&ext_conn, &project_a, &tx).await;

    let mut synced_a = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced {
                mirror,
                ws_live: true,
                ..
            } = ev
                && mirror.project_dir() == project_a.as_path()
                && mirror.revision() == 1
            {
                synced_a = Some(mirror);
                break;
            }
        }
        if synced_a.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let synced_a = synced_a.expect("Project A live WS diff stream must remain active");
    assert_eq!(synced_a.project().title, "Active Stay Studio Rev 1");

    ext_conn.shutdown().await.expect("shutdown test daemon");
}
