use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fluent_bundle::FluentArgs;
use tempfile::TempDir;
use zonda_doc::{Project, init_project_in_dir};
use zonda_proto::{DiffKind, DiffOp, DocumentDiff};
use zonda_ui::daemon::{
    BridgeCommand, BridgeEvent, DAEMON_PROTOCOL_VERSION, DaemonBridge, DaemonConnection,
    DaemonPaths, DiscoveryRecord, ReadOnlyMirror, WsEvent,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::shell::LaunchConfig;

#[test]
fn launch_config_parses_extra_args_and_skips_double_dash() {
    let args: Vec<String> = [
        "--",
        "--runtime-dir",
        "/tmp/rt",
        "--config-dir",
        "/tmp/cfg",
        "--projects-dir",
        "/tmp/proj",
        "--locale",
        "es-AR",
        "--project",
        "/tmp/p1",
        "--new-project-name",
        "Spot 01",
        "--open-folder-path",
        "/tmp/ext",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let cfg = LaunchConfig::from_extra_args(&args);
    assert_eq!(cfg.runtime_dir, Some(PathBuf::from("/tmp/rt")));
    assert_eq!(cfg.config_dir, Some(PathBuf::from("/tmp/cfg")));
    assert_eq!(cfg.projects_dir, Some(PathBuf::from("/tmp/proj")));
    assert_eq!(cfg.locale.as_deref(), Some("es-AR"));
    assert_eq!(cfg.project, Some(PathBuf::from("/tmp/p1")));
    assert_eq!(cfg.new_project_name.as_deref(), Some("Spot 01"));
    assert_eq!(cfg.open_folder_path, Some(PathBuf::from("/tmp/ext")));
}

#[test]
fn fluent_plural_rules_render_singular_and_plural_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");

    let mut one = FluentArgs::new();
    one.set("count", 1i64);
    let mut many = FluentArgs::new();
    many.set("count", 4i64);

    assert_eq!(catalog.lookup_args("switcher-projects-count", &one), "1 project");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &many), "4 projects");

    catalog.set_locale("es").expect("switch to es");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &one), "1 proyecto");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &many), "4 proyectos");
}

#[test]
fn discovery_record_rejects_short_token_zero_pid_and_oversized_file() {
    let tmp = TempDir::new().expect("tempdir");

    // Short token (< 256 bits)
    let short_token = DiscoveryRecord {
        pid: 123,
        port: 9000,
        token: "deadbeef".to_string(),
        protocol_version: DAEMON_PROTOCOL_VERSION,
    };
    assert!(short_token.validate().is_err());

    // Zero PID
    let zero_pid = DiscoveryRecord {
        pid: 0,
        port: 9000,
        token: "a".repeat(64),
        protocol_version: DAEMON_PROTOCOL_VERSION,
    };
    assert!(zero_pid.validate().is_err());

    // Oversized daemon.json (> 16 KiB)
    let oversized = format!("{{\"pad\":\"{}\"}}", "x".repeat(32 * 1024));
    fs::write(tmp.path().join("daemon.json"), oversized).expect("write oversized discovery");
    assert!(DiscoveryRecord::read_from_dir(tmp.path()).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Group/world readable daemon.json (0644) must be rejected
        let valid_json = serde_json::to_string(&DiscoveryRecord {
            pid: 42,
            port: 9001,
            token: "a".repeat(64),
            protocol_version: DAEMON_PROTOCOL_VERSION,
        })
        .expect("serialize discovery");
        let insecure_dir = tmp.path().join("insecure");
        fs::create_dir_all(&insecure_dir).expect("mkdir insecure");
        let disc_path = insecure_dir.join("daemon.json");
        fs::write(&disc_path, &valid_json).expect("write discovery");
        fs::set_permissions(&disc_path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
        assert!(
            DiscoveryRecord::read_from_dir(&insecure_dir).is_err(),
            "world/group-readable daemon.json must be rejected"
        );

        // Symlinked runtime_dir must be rejected
        let symlink_rt = tmp.path().join("rt_link");
        std::os::unix::fs::symlink(&insecure_dir, &symlink_rt).expect("symlink runtime_dir");
        assert!(
            DiscoveryRecord::read_from_dir(&symlink_rt).is_err(),
            "symlinked runtime_dir must be rejected"
        );
    }
}

#[tokio::test]
async fn read_only_mirror_resyncs_over_http_on_ws_revision_gap() {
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
    let zondad_bin = target_profile.join(if cfg!(windows) { "zondad.exe" } else { "zondad" });
    if !zondad_bin.is_file() {
        return;
    }

    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("proj");
    let (canonical_proj, _) =
        init_project_in_dir(&proj_dir, "Mirror Test", "2026-12-15T00:00:00Z").expect("init proj");

    let paths = DaemonPaths {
        runtime_dir: tmp.path().join("rt"),
        config_dir: tmp.path().join("cfg"),
        projects_dir: tmp.path().join("projects"),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn");
    let _ = conn
        .open_project(&canonical_proj, Some(&paths.config_dir))
        .await
        .expect("open project");

    // Seed a deliberately stale mirror with wrong revision & old title
    let stale_project = Project::new("Stale Title", "2026-12-15T00:00:00Z").expect("stale project");
    let mut mirror = ReadOnlyMirror::from_parts(canonical_proj.clone(), 99, stale_project);

    // Feed a gap event (`base_revision: 5 != local_revision: 99`) -> must resync from HTTP snapshot
    let gap_event = WsEvent::Diff {
        project_dir: canonical_proj.to_string_lossy().into_owned(),
        base_revision: 5,
        revision: 6,
        diff: DocumentDiff {
            base_revision: 5,
            revision: 6,
            kind: DiffKind::Commit,
            label: "gap test".to_string(),
            ops: vec![DiffOp::DeliverableRemoved {
                deliverable_id: "none".to_string(),
            }],
        },
    };

    let changed = mirror
        .reconcile_ws_event(&conn, &gap_event)
        .await
        .expect("reconcile gap");
    assert!(changed);
    assert_eq!(mirror.project().title, "Mirror Test");
    assert_eq!(mirror.revision(), 0);

    conn.shutdown().await.expect("shutdown daemon");
}

fn locate_zondad_binary() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let target_profile = current.parent().and_then(|p| {
        if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
            p.parent()
        } else {
            Some(p)
        }
    })?;
    let bin = target_profile.join(if cfg!(windows) { "zondad.exe" } else { "zondad" });
    bin.is_file().then_some(bin)
}

#[tokio::test]
async fn daemon_bridge_lazy_reconnect_emits_connected_before_command_result() {
    let Some(real_zondad) = locate_zondad_binary() else {
        return;
    };
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let delayed_bin = tmp.path().join("delayed-zondad");

    // Initial startup fails because `delayed_bin` does not exist yet and no daemon is running.
    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(delayed_bin.clone()),
    };
    let (bridge, initial) = DaemonBridge::start(paths, None, Duration::from_secs(3));
    assert!(
        matches!(initial, Some(BridgeEvent::Disconnected { .. })),
        "expected initial Disconnected event when daemon binary is absent, got {initial:?}"
    );

    // Now start a real zondad in `runtime_dir` (simulating daemon becoming available later).
    let live_conn = DaemonConnection::connect_or_spawn(&DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(real_zondad),
    })
    .await
    .expect("spawn zondad");
    let expected_pid = live_conn.discovery().pid;

    // Issue a command through the previously disconnected bridge.
    bridge.send_async(BridgeCommand::NewDefaultProject {
        name: "Recovered Project".to_string(),
    });

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        events.extend(bridge.drain_events());
        let saw_connected = events
            .iter()
            .any(|e| matches!(e, BridgeEvent::Connected { pid, .. } if *pid == expected_pid));
        let saw_updated = events
            .iter()
            .any(|e| matches!(e, BridgeEvent::ProjectsUpdated { .. }));
        if saw_connected && saw_updated {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let connected_pos = events
        .iter()
        .position(|e| matches!(e, BridgeEvent::Connected { pid, ws_live: true, .. } if *pid == expected_pid));
    let updated_pos = events.iter().position(|e| {
        matches!(
            e,
            BridgeEvent::ProjectsUpdated {
                active_mirror: Some(m),
                ws_live: true,
                ..
            } if m.project().title == "Recovered Project"
        )
    });
    assert!(
        connected_pos.is_some(),
        "lazy reconnect must emit BridgeEvent::Connected with live PID, got {events:?}"
    );
    assert!(
        updated_pos.is_some(),
        "command after lazy reconnect must emit ProjectsUpdated, got {events:?}"
    );
    assert!(
        connected_pos < updated_pos,
        "Connected must arrive before ProjectsUpdated: {events:?}"
    );

    live_conn.shutdown().await.expect("shutdown test daemon");
}

#[tokio::test]
async fn daemon_bridge_detects_daemon_shutdown_emits_disconnected_and_recovers() {
    let Some(real_zondad) = locate_zondad_binary() else {
        return;
    };
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(real_zondad),
    };
    let (bridge, initial) = DaemonBridge::start(paths, None, Duration::from_secs(5));
    let first_pid = match initial {
        Some(BridgeEvent::Connected { pid, ws_live: true, .. }) => pid,
        other => panic!("expected initial Connected with ws_live=true, got {other:?}"),
    };

    // Shut down the running daemon externally so the WebSocket stream closes.
    let existing = DaemonConnection::connect_existing(&runtime_dir)
        .await
        .expect("connect existing");
    existing.shutdown().await.expect("shutdown first daemon");

    // Bridge must detect WS close, probe health, clear `conn`, and push Disconnected.
    let mut saw_disconnected = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if matches!(ev, BridgeEvent::Disconnected { .. }) {
                saw_disconnected = true;
                break;
            }
        }
        if saw_disconnected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_disconnected,
        "bridge must emit BridgeEvent::Disconnected when zondad shuts down"
    );

    // Next user command must auto-spawn a fresh zondad, emit Connected with a new PID, and succeed.
    bridge.send_async(BridgeCommand::NewDefaultProject {
        name: "Post Recovery".to_string(),
    });

    let mut recovery_events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        recovery_events.extend(bridge.drain_events());
        let saw_reconnected = recovery_events
            .iter()
            .any(|e| matches!(e, BridgeEvent::Connected { pid, ws_live: true, .. } if *pid != first_pid));
        let saw_project = recovery_events.iter().any(|e| {
            matches!(
                e,
                BridgeEvent::ProjectsUpdated {
                    active_mirror: Some(m),
                    ws_live: true,
                    ..
                } if m.project().title == "Post Recovery"
            )
        });
        if saw_reconnected && saw_project {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert!(
        recovery_events.iter().any(
            |e| matches!(e, BridgeEvent::Connected { pid, ws_live: true, .. } if *pid != first_pid)
        ),
        "expected fresh Connected event with new PID after daemon recovery, got {recovery_events:?}"
    );
    assert!(
        recovery_events.iter().any(|e| matches!(
            e,
            BridgeEvent::ProjectsUpdated {
                active_mirror: Some(m),
                ws_live: true,
                ..
            } if m.project().title == "Post Recovery"
        )),
        "expected ProjectsUpdated for Post Recovery after daemon recovery, got {recovery_events:?}"
    );

    if let Ok(respawned) = DaemonConnection::connect_existing(&runtime_dir).await {
        let _ = respawned.shutdown().await;
    }
}

async fn post_external_tx(
    conn: &DaemonConnection,
    project_dir: &std::path::Path,
    tx: &zonda_proto::Transaction,
) {
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpStream;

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

    let payload = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
        "transaction": tx,
    });
    let body = serde_json::to_vec(&payload).expect("serialize tx request");
    let req = hyper::Request::builder()
        .method(hyper::Method::POST)
        .uri("/v1/projects/tx")
        .header("host", format!("127.0.0.1:{}", disc.port))
        .header("authorization", format!("Bearer {}", disc.token))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("build tx request");

    let resp = sender.send_request(req).await.expect("send tx request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("read tx response body")
        .to_bytes();
    assert!(
        status.is_success(),
        "external /v1/projects/tx failed ({status}): {}",
        String::from_utf8_lossy(&bytes)
    );
}

#[tokio::test]
async fn daemon_bridge_ws_mirror_sync_refreshes_command_registry_undo_redo_flags() {
    let Some(real_zondad) = locate_zondad_binary() else {
        return;
    };
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(real_zondad),
    };
    let (bridge, initial) = DaemonBridge::start(paths, None, Duration::from_secs(5));
    assert!(
        matches!(initial, Some(BridgeEvent::Connected { ws_live: true, .. })),
        "expected initial Connected with ws_live=true, got {initial:?}"
    );

    // Create a fresh project with empty undo/redo history.
    let created = bridge
        .send_blocking(
            BridgeCommand::NewDefaultProject {
                name: "WS History Demo".to_string(),
            },
            Duration::from_secs(5),
        )
        .expect("ProjectsUpdated reply");
    let (project_dir, initial_doc) = match created {
        BridgeEvent::ProjectsUpdated {
            active_mirror: Some(mirror),
            ws_live: true,
            command_registry: Some(reg),
            ..
        } => {
            assert!(
                reg.commands
                    .iter()
                    .any(|c| c.id == "edit.undo" && !c.enabled),
                "fresh project must start with edit.undo disabled"
            );
            assert!(
                reg.commands
                    .iter()
                    .any(|c| c.id == "edit.redo" && !c.enabled),
                "fresh project must start with edit.redo disabled"
            );
            (mirror.project_dir().to_path_buf(), mirror.project().clone())
        }
        other => panic!("expected ProjectsUpdated with active mirror and registry, got {other:?}"),
    };

    // Commit a transaction externally (simulating an agent or CLI edit).
    let ext_conn = DaemonConnection::connect_existing(&runtime_dir)
        .await
        .expect("connect existing zondad");
    let mut edited_v1 = initial_doc;
    edited_v1.title = "Edited By Agent".to_string();
    let tx1 = zonda_proto::Transaction::new(
        "agent-rename-1",
        vec![zonda_proto::Command::RestoreDocument {
            document: Box::new(edited_v1.clone()),
            copy_docs: std::collections::BTreeMap::new(),
        }],
    )
    .expect("build tx1");
    post_external_tx(&ext_conn, &project_dir, &tx1).await;

    // Wait for WS MirrorSynced carrying fresh registry with edit.undo enabled.
    let mut synced_after_tx1 = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced {
                mirror,
                ws_live: true,
                command_registry,
                ..
            } = ev
                && mirror.revision() == 1
            {
                synced_after_tx1 = Some((mirror, command_registry));
                break;
            }
        }
        if synced_after_tx1.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (mirror1, reg1) = synced_after_tx1.expect("expected MirrorSynced for rev 1");
    assert_eq!(mirror1.project().title, "Edited By Agent");
    let reg1 = reg1.expect("MirrorSynced must carry refreshed command_registry");
    assert!(
        reg1.commands.iter().any(|c| c.id == "edit.undo" && c.enabled),
        "edit.undo must become enabled after external WS transaction"
    );
    assert!(
        reg1.commands.iter().any(|c| c.id == "edit.redo" && !c.enabled),
        "edit.redo must remain disabled after external WS transaction"
    );

    // Externally undo via daemon: redo must become enabled over WS MirrorSynced.
    ext_conn.undo(&project_dir).await.expect("external undo");
    let mut synced_after_undo = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced {
                mirror,
                ws_live: true,
                command_registry,
                ..
            } = ev
                && mirror.revision() == 2
            {
                synced_after_undo = Some(command_registry);
                break;
            }
        }
        if synced_after_undo.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let reg2 = synced_after_undo
        .expect("expected MirrorSynced for rev 2")
        .expect("MirrorSynced after undo must carry refreshed command_registry");
    assert!(
        reg2.commands.iter().any(|c| c.id == "edit.redo" && c.enabled),
        "edit.redo must become enabled after external undo"
    );

    // Commit another external transaction, clearing the redo stack: redo must flip back to disabled.
    let mut edited_v2 = edited_v1;
    edited_v2.title = "Diverged By Agent".to_string();
    let tx2 = zonda_proto::Transaction::new(
        "agent-rename-2",
        vec![zonda_proto::Command::RestoreDocument {
            document: Box::new(edited_v2),
            copy_docs: std::collections::BTreeMap::new(),
        }],
    )
    .expect("build tx2");
    post_external_tx(&ext_conn, &project_dir, &tx2).await;

    let mut synced_after_tx2 = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced {
                mirror,
                ws_live: true,
                command_registry,
                ..
            } = ev
                && mirror.revision() == 3
            {
                synced_after_tx2 = Some(command_registry);
                break;
            }
        }
        if synced_after_tx2.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let reg3 = synced_after_tx2
        .expect("expected MirrorSynced for rev 3")
        .expect("MirrorSynced after tx2 must carry refreshed command_registry");
    assert!(
        reg3.commands.iter().any(|c| c.id == "edit.undo" && c.enabled),
        "edit.undo must remain enabled after rev 3"
    );
    assert!(
        reg3.commands.iter().any(|c| c.id == "edit.redo" && !c.enabled),
        "edit.redo must flip back to disabled when external edit clears redo stack"
    );

    ext_conn.shutdown().await.expect("shutdown test daemon");
}
