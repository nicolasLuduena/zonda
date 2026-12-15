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
    assert_eq!(mirror.project(), &snap.project);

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
