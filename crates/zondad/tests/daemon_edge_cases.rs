use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    MediaKind, MediaStorage, Page, SmartMedia, Transform2D, load_project_dir, save_project_dir,
};
use zonda_proto::{
    Command as ProtoCommand, DEFAULT_MAX_PROTO_JSON_BYTES, Transaction,
};
use zondad::{
    DISCOVERY_FILE_NAME, DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome,
    WsServerMessage, start_daemon,
};

fn send_raw_http_bytes(port: u16, raw_request: &[u8]) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    stream.write_all(raw_request).expect("write request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status_line = response.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    (status_code, response)
}

#[tokio::test]
async fn mirror_applies_all_diff_op_variants_identically_to_server_snapshot() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = tmp.path().join("mirror-all-ops");
    let created = client
        .new_project("Mirror Ops", Some(&project_dir), None, None)
        .await
        .expect("new project");
    let canonical = PathBuf::from(&created.project_dir);

    // Seed composition + SmartMedia directly on disk to also verify external-edit reload detection.
    let (_, mut doc) = load_project_dir(&canonical).expect("load");
    doc.media.insert(
        "m1".to_string(),
        SmartMedia {
            id: "m1".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/m1.png".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 64,
            width: 32,
            height: 32,
            duration: None,
        },
    );
    doc.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 100,
                    height: 100,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    save_project_dir(&canonical, &doc).expect("save seeded doc");

    let mut mirror = DocumentMirror::baseline(&client, &canonical)
        .await
        .expect("baseline");
    let mut ws = client.connect_ws(Some(&canonical)).await.expect("ws");
    let _ = ws.next_message().await; // Hello

    let make_layer = |id: &str| Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x: 10.0,
            y: 20.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Image {
            media_id: "m1".to_string(),
        },
    };

    // Exercise every DiffOp variant across a single Transaction + Undo + Redo.
    let tx = Transaction::new(
        "Exercise all ops",
        vec![
            ProtoCommand::CreateDeliverable {
                deliverable: Deliverable {
                    id: "d1".to_string(),
                    name: "Poster".to_string(),
                    composition_id: "c1".to_string(),
                    format: ExportFormat::Png,
                    width: 100,
                    height: 100,
                    copy_docs: Vec::new(),
                },
            },
            ProtoCommand::RenameDeliverable {
                deliverable_id: "d1".to_string(),
                name: "Poster Renamed".to_string(),
            },
            ProtoCommand::RenamePage {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                name: "Slide Alpha".to_string(),
            },
            ProtoCommand::AddLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer: make_layer("l1"),
                index: None,
            },
            ProtoCommand::AddLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer: make_layer("l2"),
                index: None,
            },
            ProtoCommand::ReorderLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l2".to_string(),
                to_index: 0,
            },
            ProtoCommand::TransformLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l2".to_string(),
                transform: Transform2D {
                    x: 55.0,
                    y: 66.0,
                    scale_x: 2.0,
                    scale_y: 1.5,
                    rotation_deg: 45.0,
                },
            },
            ProtoCommand::SetLayerVisibility {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
                visible: false,
            },
            ProtoCommand::SetLayerLock {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l1".to_string(),
                locked: true,
            },
        ],
    )
    .expect("tx");

    let _ = client.dispatch_tx(&canonical, tx).await.expect("dispatch");
    let _ = client.undo(&canonical).await.expect("undo");
    let _ = client.redo(&canonical).await.expect("redo");

    for expected_rev in [1u64, 2, 3] {
        let msg = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
            .await
            .expect("timeout")
            .expect("stream open")
            .expect("valid msg");
        match msg {
            WsServerMessage::Diff {
                base_revision,
                revision,
                diff,
                ..
            } => {
                let outcome = mirror
                    .apply_ws_diff(&client, base_revision, revision, &diff)
                    .await
                    .expect("apply");
                assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: expected_rev });
            }
            other => panic!("expected Diff, got {other:?}"),
        }
    }

    let snap = client.snapshot(&canonical).await.expect("snapshot");
    assert_eq!(mirror.revision(), snap.revision);
    // Diffs do not carry `updated_at`, which differs when a second passes after the baseline.
    let mut expected = snap.project;
    expected.updated_at = mirror.project().updated_at.clone();
    assert_eq!(mirror.project(), &expected);

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn duplicate_headers_and_oversized_payload_rejected_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    // Duplicate Host header rejected with 400.
    let (dup_host_status, _) = send_raw_http_bytes(
        port,
        format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(dup_host_status, 400);

    // Duplicate Authorization header rejected with 401.
    let (dup_auth_status, _) = send_raw_http_bytes(
        port,
        format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(dup_auth_status, 401);

    // Oversized JSON body (> 4 MiB) rejected with 413 without panicking.
    let huge_len = DEFAULT_MAX_PROTO_JSON_BYTES + 128;
    let mut raw = format!(
        "POST /v1/projects/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {huge_len}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes();
    raw.resize(raw.len() + huge_len, b' ');
    let (too_large_status, _) = send_raw_http_bytes(port, &raw);
    assert_eq!(too_large_status, 413);

    // GET /v1/projects/snapshot traversal rejected with 400.
    let (get_trav_status, _) = send_raw_http_bytes(
        port,
        format!(
            "GET /v1/projects/snapshot?project=/tmp/a/../b HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(get_trav_status, 400);

    // Daemon stays healthy after adversarial requests.
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    assert_eq!(client.health().await.expect("still healthy").status, "ok");

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn concurrent_transactions_serialize_monotonically_and_watchdog_exits_on_discovery_delete() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = tmp.path().join("concurrent-tx");
    let created = client
        .new_project("Concurrent TX", Some(&project_dir), None, None)
        .await
        .expect("new project");
    let canonical = PathBuf::from(&created.project_dir);

    let (_, mut doc) = load_project_dir(&canonical).expect("load");
    doc.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    save_project_dir(&canonical, &doc).expect("save");

    // Dispatch 8 concurrent CreateDeliverable transactions and verify monotonic revisions 1..=8.
    let mut handles = Vec::new();
    for idx in 0..8usize {
        let c = client.clone();
        let dir = canonical.clone();
        handles.push(tokio::spawn(async move {
            let tx = Transaction::single(
                format!("Create d{idx}"),
                ProtoCommand::CreateDeliverable {
                    deliverable: Deliverable {
                        id: format!("d{idx}"),
                        name: format!("Deliverable {idx}"),
                        composition_id: "c1".to_string(),
                        format: ExportFormat::Png,
                        width: 64,
                        height: 64,
                        copy_docs: Vec::new(),
                    },
                },
            )
            .expect("tx");
            c.dispatch_tx(&dir, tx).await.expect("dispatch")
        }));
    }

    let mut revisions = Vec::new();
    for h in handles {
        let resp = h.await.expect("join");
        assert_eq!(resp.revision, resp.base_revision + 1);
        revisions.push(resp.revision);
    }
    revisions.sort_unstable();
    assert_eq!(revisions, vec![1, 2, 3, 4, 5, 6, 7, 8]);

    let snap = client.snapshot(&canonical).await.expect("snapshot");
    assert_eq!(snap.revision, 8);
    assert_eq!(snap.project.deliverables.len(), 8);

    // Deleting daemon.json triggers watchdog clean exit without hanging.
    fs::remove_file(runtime_dir.join(DISCOVERY_FILE_NAME)).expect("remove daemon.json");
    tokio::time::timeout(Duration::from_secs(3), daemon.wait_until_shutdown())
        .await
        .expect("watchdog must shut down daemon when daemon.json is removed")
        .expect("clean shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_runtime_dir_and_post_open_zonda_json_symlink_escape_are_rejected() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");

    // 1. Symlinked runtime_dir leaf is rejected on startup.
    let outside_rt = tmp.path().join("outside-rt");
    fs::create_dir_all(&outside_rt).expect("mkdir outside");
    let symlink_rt = tmp.path().join("symlink-rt");
    symlink(&outside_rt, &symlink_rt).expect("symlink runtime_dir");

    let bad_start = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: symlink_rt,
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await;
    assert!(
        bad_start.is_err(),
        "zondad must reject a symlinked runtime_dir leaf"
    );

    // 2. Post-open replacement of zonda.json with an escaping symlink is rejected cleanly.
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("valid-rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = tmp.path().join("symlink-swap-proj");
    let created = client
        .new_project("Symlink Guard", Some(&project_dir), None, None)
        .await
        .expect("create project");
    let canonical = PathBuf::from(&created.project_dir);

    let secret_outside = tmp.path().join("outside.json");
    fs::write(&secret_outside, b"{}").expect("write outside");
    let doc_path = canonical.join("zonda.json");
    fs::remove_file(&doc_path).expect("remove zonda.json");
    symlink(&secret_outside, &doc_path).expect("symlink escaping zonda.json");

    let snap_res = client.snapshot(&canonical).await;
    assert!(
        snap_res.is_err(),
        "snapshot must reject externally swapped escaping symlink zonda.json"
    );

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn external_disk_edit_broadcasts_resync_required_before_tx_and_mirror_resyncs() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = tmp.path().join("external-edit-resync");
    let created = client
        .new_project("External Edit Resync", Some(&project_dir), None, None)
        .await
        .expect("create project");
    let canonical = PathBuf::from(&created.project_dir);

    // Seed an initial composition + deliverable, then baseline mirror and open WS stream.
    let (_, mut doc) = load_project_dir(&canonical).expect("load");
    doc.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    doc.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "Initial Poster".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical, &doc).expect("save seeded doc");

    let mut mirror = DocumentMirror::baseline(&client, &canonical)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);
    assert!(!mirror.project().media.contains_key("media-external"));

    let mut ws = client.connect_ws(Some(&canonical)).await.expect("ws");
    let _ = ws.next_message().await; // Hello

    // Simulate an out-of-band edit to zonda.json (e.g., `zonda import` or `git checkout`)
    // that does not change undo_history.json's revision (still 0).
    let (_, mut external_doc) = load_project_dir(&canonical).expect("load external");
    external_doc.media.insert(
        "media-external".to_string(),
        SmartMedia {
            id: "media-external".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/external.png".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 256,
            width: 64,
            height: 64,
            duration: None,
        },
    );
    save_project_dir(&canonical, &external_doc).expect("save external edit");

    // Dispatch a tx: daemon reloads from disk, broadcasts ResyncRequired BEFORE committing, then Diff.
    let tx = Transaction::single(
        "Rename after external edit",
        ProtoCommand::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: "After External Edit".to_string(),
        },
    )
    .expect("tx");
    let tx_resp = client.dispatch_tx(&canonical, tx).await.expect("dispatch tx");
    assert_eq!((tx_resp.base_revision, tx_resp.revision), (0, 1));

    let msg1 = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
        .await
        .expect("timeout waiting for ResyncRequired")
        .expect("ws open")
        .expect("valid ws msg1");
    assert!(
        matches!(
            &msg1,
            WsServerMessage::ResyncRequired {
                project_dir: ev_dir,
                latest_revision: 0,
            } if ev_dir == &created.project_dir
        ),
        "expected ResyncRequired before Diff after external edit, got {msg1:?}"
    );

    let msg2 = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
        .await
        .expect("timeout waiting for Diff")
        .expect("ws open")
        .expect("valid ws msg2");
    assert!(
        matches!(
            &msg2,
            WsServerMessage::Diff {
                base_revision: 0,
                revision: 1,
                ..
            }
        ),
        "expected Diff (0 -> 1) after ResyncRequired, got {msg2:?}"
    );

    // Reconcile both WS messages through DocumentMirror and confirm full parity including imported media.
    let outcome1 = mirror
        .apply_ws_message(&client, &msg1)
        .await
        .expect("apply ResyncRequired");
    assert!(matches!(outcome1, Some(MirrorSyncOutcome::Resynced { .. })));

    let _ = mirror
        .apply_ws_message(&client, &msg2)
        .await
        .expect("apply Diff");

    let server_snap = client.snapshot(&canonical).await.expect("server snapshot");
    assert_eq!(mirror.revision(), 1);
    assert!(
        mirror.project().media.contains_key("media-external"),
        "mirror must reflect externally edited SmartMedia after ResyncRequired"
    );
    assert_eq!(
        mirror.project().deliverables["d1"].name,
        "After External Edit"
    );
    assert_eq!(mirror.project(), &server_snap.project);

    // Also verify an external edit observed during snapshot triggers ResyncRequired without any tx.
    let (_, mut external_doc2) = load_project_dir(&canonical).expect("load external 2");
    external_doc2.title = "Retitled On Disk".to_string();
    save_project_dir(&canonical, &external_doc2).expect("save external edit 2");

    let snap2 = client.snapshot(&canonical).await.expect("snapshot 2");
    assert_eq!(snap2.project.title, "Retitled On Disk");

    let msg3 = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
        .await
        .expect("timeout waiting for snapshot ResyncRequired")
        .expect("ws open")
        .expect("valid ws msg3");
    assert!(
        matches!(
            &msg3,
            WsServerMessage::ResyncRequired {
                latest_revision: 1,
                ..
            }
        ),
        "expected ResyncRequired when snapshot reloads external edit, got {msg3:?}"
    );
    let _ = mirror
        .apply_ws_message(&client, &msg3)
        .await
        .expect("resync after snapshot reload");
    assert_eq!(mirror.project().title, "Retitled On Disk");
    assert_eq!(mirror.project(), &snap2.project);

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn unfiltered_ws_stream_ignores_other_project_events_and_handles_lagged_empty_resync() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let dir_a = tmp.path().join("proj-a");
    let dir_b = tmp.path().join("proj-b");
    let created_a = client
        .new_project("Project A", Some(&dir_a), None, None)
        .await
        .expect("create A");
    let created_b = client
        .new_project("Project B", Some(&dir_b), None, None)
        .await
        .expect("create B");
    let canonical_a = PathBuf::from(&created_a.project_dir);
    let canonical_b = PathBuf::from(&created_b.project_dir);

    for canonical in [&canonical_a, &canonical_b] {
        let (_, mut doc) = load_project_dir(canonical).expect("load");
        doc.compositions.insert(
            "c1".to_string(),
            Composition {
                id: "c1".to_string(),
                name: "Main".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![],
                    }],
                },
            },
        );
        save_project_dir(canonical, &doc).expect("save");
    }

    let mut mirror_a = DocumentMirror::baseline(&client, &canonical_a)
        .await
        .expect("baseline A");
    let _ = client.snapshot(&canonical_b).await.expect("baseline B");
    assert_eq!(mirror_a.revision(), 0);

    // Connect an UNFILTERED WebSocket stream (`None`) receiving events for both A and B.
    let mut ws = client.connect_ws(None).await.expect("connect unfiltered ws");
    let _ = ws.next_message().await; // Hello

    // 1. Dispatch a transaction on project B (revision 0 -> 1).
    let tx_b = Transaction::single(
        "Create B deliverable",
        ProtoCommand::CreateDeliverable {
            deliverable: Deliverable {
                id: "deliv-b".to_string(),
                name: "From Project B".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        },
    )
    .expect("tx_b");
    let _ = client
        .dispatch_tx(&canonical_b, tx_b)
        .await
        .expect("dispatch B");

    let ws_b = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
        .await
        .expect("timeout ws_b")
        .expect("ws open")
        .expect("valid ws_b");
    let outcome_b = mirror_a
        .apply_ws_message(&client, &ws_b)
        .await
        .expect("apply_ws_message for B");
    assert_eq!(
        outcome_b, None,
        "mirror_a must ignore Diff messages targeting project B"
    );
    assert_eq!(mirror_a.revision(), 0);
    assert!(!mirror_a.project().deliverables.contains_key("deliv-b"));

    // 2. Unrelated project B ResyncRequired must also be ignored without resyncing A.
    let resync_b = WsServerMessage::ResyncRequired {
        project_dir: created_b.project_dir.clone(),
        latest_revision: 1,
    };
    let outcome_resync_b = mirror_a
        .apply_ws_message(&client, &resync_b)
        .await
        .expect("apply_ws_message for B ResyncRequired");
    assert_eq!(
        outcome_resync_b, None,
        "mirror_a must ignore ResyncRequired targeting project B"
    );

    // 3. Project A's own diff (0 -> 1) applies cleanly incrementally without spurious resync.
    let tx_a = Transaction::single(
        "Create A deliverable",
        ProtoCommand::CreateDeliverable {
            deliverable: Deliverable {
                id: "deliv-a".to_string(),
                name: "From Project A".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        },
    )
    .expect("tx_a");
    let _ = client
        .dispatch_tx(&canonical_a, tx_a)
        .await
        .expect("dispatch A");

    let ws_a = tokio::time::timeout(Duration::from_millis(100), ws.next_message())
        .await
        .expect("timeout ws_a")
        .expect("ws open")
        .expect("valid ws_a");
    let outcome_a = mirror_a
        .apply_ws_message(&client, &ws_a)
        .await
        .expect("apply_ws_message for A");
    assert_eq!(
        outcome_a,
        Some(MirrorSyncOutcome::Applied { revision: 1 }),
        "mirror_a must apply its own diff incrementally"
    );
    assert_eq!(mirror_a.revision(), 1);
    assert!(mirror_a.project().deliverables.contains_key("deliv-a"));
    assert!(!mirror_a.project().deliverables.contains_key("deliv-b"));

    // 4. Empty project_dir on lagged unfiltered ResyncRequired DOES resync mirror_a.
    let lagged_resync = WsServerMessage::ResyncRequired {
        project_dir: String::new(),
        latest_revision: 0,
    };
    let outcome_lagged = mirror_a
        .apply_ws_message(&client, &lagged_resync)
        .await
        .expect("apply lagged ResyncRequired");
    assert_eq!(
        outcome_lagged,
        Some(MirrorSyncOutcome::Resynced {
            expected_base_revision: 1,
            observed_base_revision: 0,
            revision: 1,
        })
    );
    let snap_a = client.snapshot(&canonical_a).await.expect("snap A");
    assert_eq!(mirror_a.project(), &snap_a.project);

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn timed_composition_preset_apply_empty_body_reload_and_global_cache_invalidation() {
    use http::header::{AUTHORIZATION, HOST};
    use http::{Method, Request, StatusCode};
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpStream;
    use zonda_doc::init_project_in_dir;

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("cfg");
    fs::create_dir_all(&projects_dir).expect("projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start daemon");

    let info = daemon.discovery().clone();
    let client = DaemonClient::from_discovery(info.clone());

    // Seed a project with a TIMED composition.
    let (proj_dir, mut project) = init_project_in_dir(
        &projects_dir.join("timed-reel"),
        "Timed Reel",
        "2026-12-15T00:00:00Z",
    )
    .expect("init");
    project.compositions.insert(
        "timed_1".to_string(),
        zonda_doc::Composition {
            id: "timed_1".to_string(),
            name: "Main Timeline".to_string(),
            body: zonda_doc::CompositionKind::Timed {
                timeline: zonda_doc::Timeline {
                    width: 640,
                    height: 360,
                    background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: zonda_time::FrameRate::FPS_30,
                    duration: zonda_time::Ticks::from_seconds(3).expect("3s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    let _ = zonda_doc::save_project_dir(&proj_dir, &project).expect("save timed project");

    // 1. Prime project-scoped plugin cache, then add a global plugin and trigger global empty-body reload.
    let before = client
        .list_plugins(Some(&proj_dir), None)
        .await
        .expect("list plugins");
    assert!(
        !before
            .platform_presets
            .iter()
            .any(|p| p.preset.id == "global-cinema")
    );

    let global_plugins = config_dir.join("plugins");
    fs::create_dir_all(&global_plugins).expect("create global plugins");
    fs::write(
        global_plugins.join("cinema.json"),
        r#"{
            "schema_version": 1,
            "id": "global.cinema",
            "name": "Global Cinema",
            "version": "1.0.0",
            "platform_presets": [{
                "id": "global-cinema",
                "name": "Cinema 2.39:1",
                "aspect_ratio": "2.39:1",
                "width": 2048,
                "height": 858,
                "platforms": ["YouTube"],
                "export_defaults": { "format": "png", "frame_rate": { "num": 24, "den": 1 } },
                "safe_zones": {
                    "action_safe": { "x": 0.05, "y": 0.05, "width": 0.9, "height": 0.9 },
                    "title_safe": { "x": 0.1, "y": 0.1, "width": 0.8, "height": 0.8 }
                }
            }]
        }"#,
    )
    .expect("write global cinema plugin");

    // Raw POST /v1/plugins/reload with empty body uses default config_dir and invalidates project caches.
    let stream = TcpStream::connect(("127.0.0.1", info.port))
        .await
        .expect("connect");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/plugins/reload")
        .header(HOST, format!("127.0.0.1:{}", info.port))
        .header(AUTHORIZATION, format!("Bearer {}", info.token))
        .body(Full::new(Bytes::new()))
        .expect("build empty reload");
    let resp = sender.send_request(req).await.expect("send reload");
    assert_eq!(resp.status(), StatusCode::OK);

    // Project-scoped query now picks up the reloaded global plugin!
    let after = client
        .list_plugins(Some(&proj_dir), None)
        .await
        .expect("list after global reload");
    assert!(
        after
            .platform_presets
            .iter()
            .any(|p| p.preset.id == "global-cinema")
    );

    // 2. Apply preset to timed composition and verify mirror sync + undo/redo + 404 on unknown preset.
    let mut mirror = DocumentMirror::baseline(&client, &proj_dir)
        .await
        .expect("mirror");
    let mut ws = client.connect_ws(Some(&proj_dir)).await.expect("ws");
    let _ = tokio::time::timeout(Duration::from_secs(2), ws.next_message())
        .await
        .expect("hello");

    let tx_resp = client
        .apply_platform_preset(&proj_dir, "timed_1", "9:16", None)
        .await
        .expect("apply 9:16 to timed comp");
    assert_eq!(tx_resp.revision, 1);

    let ws_msg = tokio::time::timeout(Duration::from_secs(2), ws.next_message())
        .await
        .expect("ws diff")
        .expect("open")
        .expect("valid");
    let outcome = mirror
        .apply_ws_message(&client, &ws_msg)
        .await
        .expect("apply mirror")
        .expect("some");
    assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: 1 });
    match &mirror.project().compositions["timed_1"].body {
        zonda_doc::CompositionKind::Timed { timeline } => {
            assert_eq!((timeline.width, timeline.height), (1080, 1920));
        }
        zonda_doc::CompositionKind::Static { .. } => panic!("expected timed"),
    }

    let missing_err = client
        .apply_platform_preset(&proj_dir, "timed_1", "does-not-exist", None)
        .await
        .expect_err("unknown preset must return 404");
    assert!(matches!(
        missing_err,
        zondad::DaemonError::HttpStatus { status: 404, .. }
    ));

    let _ = client.undo(&proj_dir).await.expect("undo timed preset");
    let snap = client.snapshot(&proj_dir).await.expect("snapshot");
    match &snap.project.compositions["timed_1"].body {
        zonda_doc::CompositionKind::Timed { timeline } => {
            assert_eq!((timeline.width, timeline.height), (640, 360));
        }
        zonda_doc::CompositionKind::Static { .. } => panic!("expected timed"),
    }

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn external_snapshot_restore_of_copy_docs_triggers_resync_and_mirror_parity() {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use tokio::time::timeout;
    use zonda_doc::{CopyDoc, init_project_in_dir};
    use zonda_engine::ProjectEngine;

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let proj_dir = tmp.path().join("proj-ext-copy-restore");
    let (canonical, mut doc) =
        init_project_in_dir(&proj_dir, "Ext Copy Restore", "2026-12-15T19:30:00Z")
            .expect("init");
    doc.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Comp 1".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    doc.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "D1".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical, &doc).expect("save");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client
        .connect_ws(Some(&canonical))
        .await
        .expect("connect ws");
    let _ = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("hello timeout");

    let mut mirror = DocumentMirror::baseline(&client, &canonical)
        .await
        .expect("baseline");

    // Create Copy Doc v1 through zondad.
    let v1_md = "# Checkpoint V1\n\n¡Texto original!\n";
    let tx1 = Transaction::single(
        "Create copy v1",
        ProtoCommand::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "cd1".to_string(),
                title: "Notes".to_string(),
                path: "docs/notes.md".to_string(),
                language: Some("es".to_string()),
            },
            content: v1_md.to_string(),
        },
    )
    .expect("tx1");
    let _ = client.dispatch_tx(&canonical, tx1).await.expect("tx1");
    let msg1 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("msg1 timeout")
        .expect("ws open")
        .expect("parse msg1");
    let _ = mirror
        .apply_ws_message(&client, &msg1)
        .await
        .expect("apply msg1");
    assert_eq!(mirror.copy_doc_content("docs/notes.md"), Some(v1_md));

    // Take an external snapshot at v1 (simulating `zonda snapshot create`).
    let snap_id = {
        let mut ext_eng = ProjectEngine::open(&canonical).expect("open ext");
        ext_eng
            .create_named_snapshot("V1 Copy", "2026-12-15T19:31:00Z")
            .expect("create snap")
            .snapshot_id
    };

    // Update Copy Doc to v2 through zondad.
    let v2_md = "# Mutated V2\n\nDifferent content.\n";
    let tx2 = Transaction::single(
        "Update copy v2",
        ProtoCommand::UpdateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc_id: "cd1".to_string(),
            content: v2_md.to_string(),
        },
    )
    .expect("tx2");
    let _ = client.dispatch_tx(&canonical, tx2).await.expect("tx2");
    let msg2 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("msg2 timeout")
        .expect("ws open")
        .expect("parse msg2");
    let _ = mirror
        .apply_ws_message(&client, &msg2)
        .await
        .expect("apply msg2");
    assert_eq!(mirror.copy_doc_content("docs/notes.md"), Some(v2_md));

    // Restore snapshot externally (simulating `zonda snapshot restore`).
    {
        let mut ext_eng = ProjectEngine::open(&canonical).expect("open ext restore");
        let _ = ext_eng.restore_snapshot(&snap_id).expect("restore snap");
    }

    // Trigger zondad snapshot fetch -> detects disk change, emits ResyncRequired, returns V1!
    let snap_resp = client.snapshot(&canonical).await.expect("snapshot resync");
    assert_eq!(
        snap_resp.copy_docs.get("docs/notes.md").map(String::as_str),
        Some(v1_md)
    );

    let resync_msg = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("resync timeout")
        .expect("ws open")
        .expect("parse resync");
    assert!(matches!(resync_msg, WsServerMessage::ResyncRequired { .. }));
    let outcome = mirror
        .apply_ws_message(&client, &resync_msg)
        .await
        .expect("apply resync");
    assert!(matches!(outcome, Some(MirrorSyncOutcome::Resynced { .. })));
    assert_eq!(mirror.copy_doc_content("docs/notes.md"), Some(v1_md));

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown");
}
