use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME, Deliverable, ExportFormat,
    Page, init_project_in_dir, save_project_dir,
};
use zonda_proto::{Command, DiffKind, DiffOp, Transaction};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, WsServerMessage, start_daemon,
};

fn loopback_ephemeral() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

fn seed_project(dir: &Path) -> std::path::PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "A5 Daemon Sync", "2026-12-15T18:00:00Z").expect("init project");
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 640,
                    height: 640,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main Deliverable".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 640,
            height: 640,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

#[tokio::test]
async fn copy_doc_commands_undo_redo_and_resync_stream_over_zondad_ws_mirror() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_project(&tmp.path().join("proj-ws-copy"));

    let daemon = start_daemon(DaemonConfig {
        bind_addr: loopback_ephemeral(),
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
        .expect("connect ws");

    // Expect Hello first.
    let hello = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("hello timeout")
        .expect("ws open")
        .expect("parse hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let mut mirror = DocumentMirror::baseline(&client, &canonical_project)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);
    assert!(mirror.copy_docs().is_empty());

    // 1. CreateCopyDoc via zondad HTTP -> streamed WS diff -> incremental mirror update.
    let initial_md = "# Caption\n\n¡Hola mundo! áéíóúñ¿¡\n";
    let tx_create = Transaction::single(
        "Create Spanish Copy Doc",
        Command::CreateCopyDoc {
            deliverable_id: "deliv-main".to_string(),
            copy_doc: CopyDoc {
                id: "copy-es".to_string(),
                title: "Caption ES".to_string(),
                path: "docs/caption-es.md".to_string(),
                language: Some("es".to_string()),
            },
            content: initial_md.to_string(),
        },
    )
    .expect("tx_create");
    let resp1 = client
        .dispatch_tx(&canonical_project, tx_create)
        .await
        .expect("dispatch create");
    assert_eq!(resp1.revision, 1);

    let msg1 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg1 timeout")
        .expect("ws open")
        .expect("parse msg1");
    assert!(matches!(
        msg1,
        WsServerMessage::Diff {
            base_revision: 0,
            revision: 1,
            ref diff,
            ..
        } if matches!(diff.ops.first(), Some(DiffOp::CopyDocCreated { .. }))
    ));
    let outcome1 = mirror
        .apply_ws_message(&client, &msg1)
        .await
        .expect("apply msg1");
    assert_eq!(outcome1, Some(MirrorSyncOutcome::Applied { revision: 1 }));
    assert_eq!(mirror.copy_doc_content("docs/caption-es.md"), Some(initial_md));
    assert_eq!(
        mirror
            .project()
            .deliverables
            .get("deliv-main")
            .expect("deliverable")
            .copy_docs
            .len(),
        1
    );

    // 2. UpdateCopyDoc via zondad HTTP -> incremental mirror update.
    let updated_md = "# Caption V2\n\nUpdated multilingual copy: diseño gráfico.\n";
    let tx_update = Transaction::single(
        "Update Spanish Copy Doc",
        Command::UpdateCopyDoc {
            deliverable_id: "deliv-main".to_string(),
            copy_doc_id: "copy-es".to_string(),
            content: updated_md.to_string(),
        },
    )
    .expect("tx_update");
    let resp2 = client
        .dispatch_tx(&canonical_project, tx_update)
        .await
        .expect("dispatch update");
    assert_eq!(resp2.revision, 2);

    let msg2 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg2 timeout")
        .expect("ws open")
        .expect("parse msg2");
    let outcome2 = mirror
        .apply_ws_message(&client, &msg2)
        .await
        .expect("apply msg2");
    assert_eq!(outcome2, Some(MirrorSyncOutcome::Applied { revision: 2 }));
    assert_eq!(mirror.copy_doc_content("docs/caption-es.md"), Some(updated_md));

    // 3. Undo via zondad HTTP -> incremental mirror revert back to initial_md.
    let undo_resp = client.undo(&canonical_project).await.expect("undo");
    assert_eq!(undo_resp.diff.kind, DiffKind::Undo);
    let msg3 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg3 timeout")
        .expect("ws open")
        .expect("parse msg3");
    let outcome3 = mirror
        .apply_ws_message(&client, &msg3)
        .await
        .expect("apply msg3");
    assert_eq!(outcome3, Some(MirrorSyncOutcome::Applied { revision: 3 }));
    assert_eq!(mirror.copy_doc_content("docs/caption-es.md"), Some(initial_md));
    assert_eq!(
        fs::read_to_string(canonical_project.join(DOCS_DIR_NAME).join("caption-es.md"))
            .expect("read reverted file on disk"),
        initial_md
    );

    // 4. Redo via zondad HTTP + verify fresh HTTP baseline mirror matches exact copy_docs.
    let _ = client.redo(&canonical_project).await.expect("redo");
    let msg4 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg4 timeout")
        .expect("ws open")
        .expect("parse msg4");
    let outcome4 = mirror
        .apply_ws_message(&client, &msg4)
        .await
        .expect("apply msg4");
    assert_eq!(outcome4, Some(MirrorSyncOutcome::Applied { revision: 4 }));
    assert_eq!(mirror.copy_doc_content("docs/caption-es.md"), Some(updated_md));

    let fresh_mirror = DocumentMirror::baseline(&client, &canonical_project)
        .await
        .expect("fresh baseline mirror");
    assert_eq!(fresh_mirror.revision(), 4);
    assert_eq!(fresh_mirror.copy_docs(), mirror.copy_docs());
    assert_eq!(fresh_mirror.project().deliverables, mirror.project().deliverables);
    assert_eq!(fresh_mirror.project().compositions, mirror.project().compositions);
    assert_eq!(fresh_mirror.project().media, mirror.project().media);
    assert_eq!(fresh_mirror.project().ext, mirror.project().ext);

    // 5. Adversarial traversal CreateCopyDoc sent over HTTP is rejected with zero FS side effects.
    let bad_tx = Transaction {
        label: "Traversal over HTTP".to_string(),
        commands: vec![Command::CreateCopyDoc {
            deliverable_id: "deliv-main".to_string(),
            copy_doc: CopyDoc {
                id: "evil".to_string(),
                title: "Evil".to_string(),
                path: "../evil.md".to_string(),
                language: None,
            },
            content: "pwned".to_string(),
        }],
    };
    assert!(
        client.dispatch_tx(&canonical_project, bad_tx).await.is_err(),
        "traversal CopyDoc transaction over HTTP must be rejected"
    );
    assert!(!tmp.path().join("evil.md").exists());

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}
