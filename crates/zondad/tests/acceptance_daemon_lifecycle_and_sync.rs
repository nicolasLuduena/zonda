use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    MediaKind, MediaStorage, Page, SmartMedia, Transform2D, load_project_dir, save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, DiffKind, Transaction};
use zondad::{
    DAEMON_PROTOCOL_VERSION, DISCOVERY_FILE_NAME, DaemonClient, DaemonConfig, DiscoveryInfo,
    DocumentMirror, MirrorSyncOutcome, WsServerMessage, start_daemon,
};

fn zondad_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zondad")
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

fn seed_static_project(project_dir: &Path) {
    let (canonical_dir, mut project) = load_project_dir(project_dir).expect("load project");
    project.media.insert(
        "media-quad".to_string(),
        SmartMedia {
            id: "media-quad".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/quad.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 128,
            width: 32,
            height: 32,
            duration: None,
        },
    );
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Poster".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
}

#[tokio::test]
async fn daemon_binds_loopback_writes_0600_discovery_and_converges_concurrent_startups() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");

    // 1. Non-loopback bind (0.0.0.0) must be rejected before binding any socket.
    let non_loopback = start_daemon(DaemonConfig {
        bind_addr: "0.0.0.0:0".parse().expect("valid socket addr"),
        runtime_dir: tmp.path().join("bad-rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await;
    assert!(
        non_loopback.is_err(),
        "zondad must reject non-loopback 0.0.0.0 bind address"
    );

    // 2. Spawn 4 concurrent zondad processes targeting the same isolated runtime dir.
    let mut children = Vec::new();
    for _ in 0..4 {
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
        children.push(child);
    }

    let discovery = wait_for_discovery(&runtime_dir, Duration::from_secs(5));

    // Verify discovery fields: valid pid, non-zero port, >= 256-bit random token, protocol_version.
    assert!(discovery.pid > 0, "pid must be positive");
    assert!(discovery.port > 0, "port must be bound");
    assert_eq!(discovery.protocol_version, DAEMON_PROTOCOL_VERSION);
    assert!(
        discovery.token.len() >= 64
            && discovery.token.bytes().all(|b| b.is_ascii_hexdigit()),
        "token must encode >= 256 bits of cryptographic entropy (expected >= 64 hex chars), got len={}",
        discovery.token.len()
    );

    // Verify Debug representation never leaks the bearer token.
    let debug_str = format!("{discovery:?}");
    assert!(
        !debug_str.contains(&discovery.token),
        "DiscoveryInfo Debug output must redact bearer token"
    );

    // Verify Unix permissions: parent dir 0700 and discovery file 0600.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&runtime_dir)
            .expect("runtime_dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "runtime directory must have mode 0700, got {:o}",
            dir_mode
        );

        let file_mode = fs::metadata(runtime_dir.join(DISCOVERY_FILE_NAME))
            .expect("daemon.json metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            file_mode, 0o600,
            "daemon.json must have mode 0600, got {:o}",
            file_mode
        );
    }

    // Verify authenticated health probe succeeds against loopback.
    let client = DaemonClient::from_discovery(discovery.clone());
    let health = client.health().await.expect("authenticated health probe");
    assert_eq!(health.status, "ok");
    assert_eq!(health.pid, discovery.pid);
    assert_eq!(health.protocol_version, DAEMON_PROTOCOL_VERSION);

    // Wait briefly for losing concurrent startups to converge and exit cleanly (code 0).
    let convergence_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut alive = 0usize;
        for child in &mut children {
            match child.try_wait().expect("try_wait child") {
                None => alive += 1,
                Some(status) => {
                    assert!(
                        status.success(),
                        "converged zondad sibling must exit cleanly with status 0, got {status}"
                    );
                }
            }
        }
        if alive == 1 {
            break;
        }
        assert!(
            Instant::now() < convergence_deadline,
            "expected concurrent startups to converge to 1 live daemon, still alive={alive}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // Verify the single surviving daemon matches discovery.pid and shuts down cleanly.
    let live_pids: Vec<u32> = children
        .iter_mut()
        .filter_map(|c| match c.try_wait().expect("try_wait") {
            None => Some(c.id()),
            Some(_) => None,
        })
        .collect();
    assert_eq!(live_pids, vec![discovery.pid]);

    client.shutdown().await.expect("graceful shutdown");
    for child in &mut children {
        let status = child.wait().expect("wait child exit");
        assert!(status.success(), "zondad must exit cleanly on shutdown");
    }

    // Fresh boot must generate a different >= 256-bit bearer token.
    let fresh = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start second daemon boot");
    assert_ne!(
        fresh.discovery().token,
        discovery.token,
        "each daemon boot must generate a fresh random bearer token"
    );
    fresh.shutdown().await.expect("shutdown second boot");
}

#[tokio::test]
async fn authenticated_http_and_ws_stream_monotonic_diffs_undo_redo_and_gap_resync() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("ws-sync-project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Create and open project via authenticated HTTP API.
    let created = client
        .new_project(
            "WS Sync Cut",
            Some(&project_dir),
            Some(&config_dir),
            Some(&projects_dir),
        )
        .await
        .expect("create project");
    let canonical_project = PathBuf::from(&created.project_dir);
    assert_eq!(created.revision, 0);

    seed_static_project(&canonical_project);

    let opened = client
        .open_project(&canonical_project, Some(&config_dir))
        .await
        .expect("open project");
    assert_eq!(opened.project_dir, created.project_dir);

    let registry = client
        .list_projects(Some(&config_dir))
        .await
        .expect("list projects");
    assert_eq!(registry.projects.len(), 1);
    assert_eq!(registry.projects[0].path, created.project_dir);

    // 2. Establish authenticated full-state baseline mirror and open WebSocket stream.
    let mut mirror = DocumentMirror::baseline(&client, &canonical_project)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);

    let mut ws = client
        .connect_ws(Some(&canonical_project))
        .await
        .expect("connect authenticated ws");

    let hello = tokio::time::timeout(Duration::from_secs(2), ws.next_message())
        .await
        .expect("hello timeout")
        .expect("ws stream open")
        .expect("valid hello");
    assert!(matches!(
        hello,
        WsServerMessage::Hello {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            ..
        }
    ));

    // 3. Dispatch a multi-command Transaction and assert WS diff arrives within <= 50 ms.
    let tx = Transaction::new(
        "Multi-op layout",
        vec![
            ProtoCommand::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster V2".to_string(),
            },
            ProtoCommand::RenamePage {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                name: "Hero Slide".to_string(),
            },
            ProtoCommand::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: Layer {
                    id: "layer-rect".to_string(),
                    name: "Overlay".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 64.0,
                        y: 48.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-quad".to_string(),
                    },
                },
                index: None,
            },
        ],
    )
    .expect("valid multi-command tx");

    let tx_started = Instant::now();
    let tx_resp = client
        .dispatch_tx(&canonical_project, tx)
        .await
        .expect("dispatch multi-command tx");
    assert_eq!((tx_resp.base_revision, tx_resp.revision), (0, 1));
    assert_eq!(tx_resp.diff.kind, DiffKind::Commit);
    assert_eq!(tx_resp.diff.ops.len(), 3);

    let ws_msg = tokio::time::timeout(Duration::from_millis(50), ws.next_message())
        .await
        .expect("WS diff must arrive within <= 50 ms on loopback")
        .expect("ws stream open")
        .expect("valid ws diff message");
    let elapsed_ms = tx_started.elapsed().as_millis();
    assert!(
        elapsed_ms <= 250,
        "end-to-end dispatch + WS receive took unexpectedly long: {elapsed_ms} ms"
    );

    match ws_msg {
        WsServerMessage::Diff {
            project_dir: ev_dir,
            base_revision,
            revision,
            diff,
        } => {
            assert_eq!(ev_dir, created.project_dir);
            assert_eq!((base_revision, revision), (0, 1));
            assert_eq!(diff, tx_resp.diff);
            let outcome = mirror
                .apply_ws_diff(&client, base_revision, revision, &diff)
                .await
                .expect("apply diff to mirror");
            assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: 1 });
            assert_eq!(mirror.revision(), 1);
            assert_eq!(
                mirror.project().deliverables["deliv-main"].name,
                "Poster V2"
            );
        }
        other => panic!("expected WsServerMessage::Diff, got {other:?}"),
    }

    // 4. Undo broadcasts (1 -> 2) over WebSocket within <= 50 ms.
    let undo_resp = client.undo(&canonical_project).await.expect("undo");
    assert_eq!((undo_resp.base_revision, undo_resp.revision), (1, 2));
    assert_eq!(undo_resp.diff.kind, DiffKind::Undo);

    let ws_undo = tokio::time::timeout(Duration::from_millis(50), ws.next_message())
        .await
        .expect("WS undo diff must arrive within <= 50 ms")
        .expect("ws stream open")
        .expect("valid ws undo");
    match ws_undo {
        WsServerMessage::Diff {
            base_revision,
            revision,
            diff,
            ..
        } => {
            assert_eq!((base_revision, revision), (1, 2));
            assert_eq!(diff.kind, DiffKind::Undo);
            let outcome = mirror
                .apply_ws_diff(&client, base_revision, revision, &diff)
                .await
                .expect("apply undo diff");
            assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: 2 });
            assert_eq!(mirror.project().deliverables["deliv-main"].name, "Poster");
        }
        other => panic!("expected WsServerMessage::Diff for undo, got {other:?}"),
    }

    // 5. Redo broadcasts (2 -> 3) over WebSocket within <= 50 ms.
    let redo_resp = client.redo(&canonical_project).await.expect("redo");
    assert_eq!((redo_resp.base_revision, redo_resp.revision), (2, 3));
    assert_eq!(redo_resp.diff.kind, DiffKind::Redo);

    let ws_redo = tokio::time::timeout(Duration::from_millis(50), ws.next_message())
        .await
        .expect("WS redo diff must arrive within <= 50 ms")
        .expect("ws stream open")
        .expect("valid ws redo");
    match ws_redo {
        WsServerMessage::Diff {
            base_revision,
            revision,
            diff,
            ..
        } => {
            assert_eq!((base_revision, revision), (2, 3));
            assert_eq!(diff.kind, DiffKind::Redo);
            let outcome = mirror
                .apply_ws_diff(&client, base_revision, revision, &diff)
                .await
                .expect("apply redo diff");
            assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: 3 });
            assert_eq!(
                mirror.project().deliverables["deliv-main"].name,
                "Poster V2"
            );
        }
        other => panic!("expected WsServerMessage::Diff for redo, got {other:?}"),
    }

    // 6. Simulated revision gap (client mirror stuck at stale revision 1) triggers HTTP snapshot resync.
    let mut stale_mirror =
        DocumentMirror::from_parts(canonical_project.clone(), 1, opened.project.clone());
    let tx_gap = Transaction::single(
        "Trigger resync",
        ProtoCommand::RenameDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: "Poster Final".to_string(),
        },
    )
    .expect("tx gap");
    let tx_gap_resp = client
        .dispatch_tx(&canonical_project, tx_gap)
        .await
        .expect("dispatch gap tx");
    assert_eq!((tx_gap_resp.base_revision, tx_gap_resp.revision), (3, 4));

    let ws_gap = tokio::time::timeout(Duration::from_millis(50), ws.next_message())
        .await
        .expect("WS gap diff must arrive within <= 50 ms")
        .expect("ws stream open")
        .expect("valid ws gap diff");
    match ws_gap {
        WsServerMessage::Diff {
            base_revision,
            revision,
            diff,
            ..
        } => {
            assert_eq!((base_revision, revision), (3, 4));
            let outcome = stale_mirror
                .apply_ws_diff(&client, base_revision, revision, &diff)
                .await
                .expect("gap must trigger full-state HTTP resync");
            assert_eq!(
                outcome,
                MirrorSyncOutcome::Resynced {
                    expected_base_revision: 1,
                    observed_base_revision: 3,
                    revision: 4,
                }
            );
            assert_eq!(stale_mirror.revision(), 4);
            let server_snapshot = client
                .snapshot(&canonical_project)
                .await
                .expect("server snapshot");
            assert_eq!(stale_mirror.project(), &server_snapshot.project);
            assert_eq!(
                stale_mirror.project().deliverables["deliv-main"].name,
                "Poster Final"
            );
        }
        other => panic!("expected WsServerMessage::Diff, got {other:?}"),
    }

    daemon.shutdown().await.expect("shutdown daemon");
}
