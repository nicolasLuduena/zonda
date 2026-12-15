use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME, Layer,
    LayerKind, PROJECT_FILE_NAME, Page, Project, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, DiffKind, Transaction};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-engine sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn seed_project_dir(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A3 Engine Studio", "2026-12-15T10:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &fixture_quad_path(), "media-quad", None)
        .expect("import fixture quad");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![Layer {
                        id: "layer-base".to_string(),
                        name: "Base Layer".to_string(),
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
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Poster PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

fn make_overlay_layer(id: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: "Overlay".to_string(),
        visible: true,
        locked: false,
        opacity: 0.75,
        transform: Transform2D {
            x: 32.0,
            y: 32.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Image {
            media_id: "media-quad".to_string(),
        },
    }
}

#[test]
fn typed_commands_cover_deliverable_page_and_layer_operations_with_monotonic_revision() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, seeded) = seed_project_dir(&tmp, "commands");
    let mut bus = CommandBus::new(seeded).expect("create command bus");
    assert_eq!(bus.revision(), 0);
    assert!(!bus.can_undo());
    assert!(!bus.can_redo());

    // 1. Deliverable create + rename + Page rename in one atomic transaction.
    let tx1 = Transaction::new(
        "Create deliverable and rename page",
        vec![
            Command::CreateDeliverable {
                deliverable: Deliverable {
                    id: "deliv-social".to_string(),
                    name: "Social Draft".to_string(),
                    composition_id: "comp-main".to_string(),
                    format: ExportFormat::Png,
                    width: 64,
                    height: 64,
                    copy_docs: Vec::new(),
                },
            },
            Command::RenameDeliverable {
                deliverable_id: "deliv-social".to_string(),
                name: "Social Square".to_string(),
            },
            Command::RenamePage {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                name: "Cover Page".to_string(),
            },
        ],
    )
    .expect("tx1");
    let diff1 = bus
        .commit(tx1, "2026-12-15T10:01:00Z")
        .expect("commit tx1");
    assert_eq!(diff1.base_revision, 0);
    assert_eq!(diff1.revision, 1);
    assert_eq!(diff1.kind, DiffKind::Commit);
    assert_eq!(diff1.ops.len(), 3);
    assert_eq!(bus.revision(), 1);
    assert_eq!(
        bus.project()
            .deliverables
            .get("deliv-social")
            .expect("new deliverable")
            .name,
        "Social Square"
    );

    // 2. Layer add, transform, reorder, visibility toggle, and lock toggle.
    let tx2 = Transaction::new(
        "Add, transform, reorder, hide, lock overlay",
        vec![
            Command::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: make_overlay_layer("layer-overlay"),
                index: None,
            },
            Command::TransformLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                transform: Transform2D {
                    x: 96.0,
                    y: 64.0,
                    scale_x: 1.5,
                    scale_y: 0.5,
                    rotation_deg: 30.0,
                },
            },
            Command::ReorderLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                to_index: 0,
            },
            Command::SetLayerVisibility {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                visible: false,
            },
            Command::SetLayerLock {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                locked: true,
            },
        ],
    )
    .expect("tx2");
    let diff2 = bus
        .commit(tx2, "2026-12-15T10:02:00Z")
        .expect("commit tx2");
    assert_eq!(diff2.base_revision, 1);
    assert_eq!(diff2.revision, 2);
    assert_eq!(diff2.ops.len(), 5);
    assert_eq!(bus.revision(), 2);

    let CompositionKind::Static { pages } = &bus.project().compositions["comp-main"].body else {
        panic!("expected static composition");
    };
    assert_eq!(pages[0].name, "Cover Page");
    assert_eq!(pages[0].layers.len(), 2);
    assert_eq!(pages[0].layers[0].id, "layer-overlay");
    assert_eq!(pages[0].layers[1].id, "layer-base");
    assert!(!pages[0].layers[0].visible);
    assert!(pages[0].layers[0].locked);
    assert_eq!(pages[0].layers[0].transform.x, 96.0);

    // 3. Locked layer rejects TransformLayer and ReorderLayer until unlocked.
    let locked_tx = Transaction::single(
        "Transform locked",
        Command::TransformLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-overlay".to_string(),
            transform: Transform2D {
                x: 10.0,
                y: 10.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        },
    )
    .expect("locked tx");
    let err = bus
        .commit(locked_tx, "2026-12-15T10:03:00Z")
        .expect_err("transforming locked layer must fail");
    assert!(
        matches!(err, EngineError::LayerLocked { ref layer_id } if layer_id == "layer-overlay"),
        "expected LayerLocked, got: {err:?}"
    );
    assert_eq!(bus.revision(), 2);

    // Unlocking then transforming in the same atomic transaction succeeds.
    let unlock_and_move = Transaction::new(
        "Unlock and move",
        vec![
            Command::SetLayerLock {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                locked: false,
            },
            Command::TransformLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-overlay".to_string(),
                transform: Transform2D {
                    x: 12.0,
                    y: 14.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
            },
        ],
    )
    .expect("unlock and move");
    let diff3 = bus
        .commit(unlock_and_move, "2026-12-15T10:04:00Z")
        .expect("commit unlock and move");
    assert_eq!(diff3.base_revision, 2);
    assert_eq!(diff3.revision, 3);
}

#[test]
fn invalid_command_in_multi_command_transaction_rolls_back_atomically_in_memory_and_on_disk() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "atomic-rollback");
    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");

    // Commit one valid baseline transaction so history file exists on disk.
    let baseline_tx = Transaction::single(
        "Baseline rename",
        Command::RenameDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: "Poster Baseline".to_string(),
        },
    )
    .expect("baseline tx");
    let _ = engine
        .commit(baseline_tx, "2026-12-15T10:05:00Z")
        .expect("commit baseline");

    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);

    let pre_project = engine.project().clone();
    let pre_revision = engine.revision();
    let pre_undo_len = engine.undo_len();
    let pre_redo_len = engine.redo_len();
    let pre_doc_bytes = fs::read(&doc_path).expect("read pre zonda.json");
    let pre_history_bytes = fs::read(&history_path).expect("read pre history");

    let failing_batches = vec![
        // Valid rename + unknown layer transform
        Transaction::new(
            "Batch with unknown layer",
            vec![
                Command::RenameDeliverable {
                    deliverable_id: "deliv-main".to_string(),
                    name: "Should Never Persist".to_string(),
                },
                Command::TransformLayer {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-does-not-exist".to_string(),
                    transform: Transform2D {
                        x: 1.0,
                        y: 2.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                },
            ],
        )
        .expect("tx unknown layer"),
        // Valid add layer + out-of-bounds reorder
        Transaction::new(
            "Batch with out-of-bounds reorder",
            vec![
                Command::AddLayer {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer: make_overlay_layer("layer-temp"),
                    index: None,
                },
                Command::ReorderLayer {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-temp".to_string(),
                    to_index: 99,
                },
            ],
        )
        .expect("tx oob reorder"),
        // Valid visibility toggle + duplicate deliverable id
        Transaction::new(
            "Batch with duplicate deliverable",
            vec![
                Command::SetLayerVisibility {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-base".to_string(),
                    visible: false,
                },
                Command::CreateDeliverable {
                    deliverable: Deliverable {
                        id: "deliv-main".to_string(),
                        name: "Duplicate".to_string(),
                        composition_id: "comp-main".to_string(),
                        format: ExportFormat::Png,
                        width: 64,
                        height: 64,
                        copy_docs: Vec::new(),
                    },
                },
            ],
        )
        .expect("tx dup deliverable"),
        // Lock layer then transform it in the same batch -> atomic rollback
        Transaction::new(
            "Batch lock then transform",
            vec![
                Command::SetLayerLock {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-base".to_string(),
                    locked: true,
                },
                Command::TransformLayer {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-base".to_string(),
                    transform: Transform2D {
                        x: 5.0,
                        y: 5.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                },
            ],
        )
        .expect("tx lock then transform"),
        // Valid rename + add layer referencing missing SmartMedia
        Transaction::new(
            "Batch missing media",
            vec![
                Command::RenamePage {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    name: "Never Saved".to_string(),
                },
                Command::AddLayer {
                    composition_id: "comp-main".to_string(),
                    page_id: "page-1".to_string(),
                    layer: Layer {
                        id: "layer-broken-media".to_string(),
                        name: "Broken".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 0.0,
                            y: 0.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-missing".to_string(),
                        },
                    },
                    index: None,
                },
            ],
        )
        .expect("tx missing media"),
    ];

    for tx in failing_batches {
        let err = engine
            .commit(tx, "2026-12-15T10:10:00Z")
            .expect_err("invalid multi-command tx must reject atomically");
        let _ = err;

        assert_eq!(engine.project(), &pre_project);
        assert_eq!(engine.revision(), pre_revision);
        assert_eq!(engine.undo_len(), pre_undo_len);
        assert_eq!(engine.redo_len(), pre_redo_len);
        assert_eq!(
            fs::read(&doc_path).expect("read zonda.json after rollback"),
            pre_doc_bytes,
            "zonda.json must remain byte-identical after rejected transaction"
        );
        assert_eq!(
            fs::read(&history_path).expect("read history after rollback"),
            pre_history_bytes,
            "undo history must remain byte-identical after rejected transaction"
        );
    }
}

#[test]
fn deterministic_undo_and_redo_replay_across_single_and_multi_command_transactions() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "undo-redo-replay");
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let s0_project = engine.project().clone();
    let s0_bytes = fs::read(&doc_path).expect("s0 bytes");

    // TX 1 (single-command): Transform base layer.
    let tx1 = Transaction::single(
        "Move base layer",
        Command::TransformLayer {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-base".to_string(),
            transform: Transform2D {
                x: 80.0,
                y: 60.0,
                scale_x: 1.5,
                scale_y: 1.5,
                rotation_deg: 90.0,
            },
        },
    )
    .expect("tx1");
    let d1 = engine
        .commit(tx1, "2026-12-15T10:01:00Z")
        .expect("commit tx1");
    assert_eq!((d1.base_revision, d1.revision, d1.kind), (0, 1, DiffKind::Commit));
    let s1_project = engine.project().clone();
    let s1_bytes = fs::read(&doc_path).expect("s1 bytes");
    assert_ne!(s1_bytes, s0_bytes);

    // TX 2 (multi-command): Add overlay, reorder to bottom, hide base, lock overlay, create deliverable.
    let tx2 = Transaction::new(
        "Multi-command composition edit",
        vec![
            Command::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: make_overlay_layer("layer-top"),
                index: None,
            },
            Command::ReorderLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-top".to_string(),
                to_index: 0,
            },
            Command::SetLayerVisibility {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-base".to_string(),
                visible: false,
            },
            Command::SetLayerLock {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-top".to_string(),
                locked: true,
            },
            Command::CreateDeliverable {
                deliverable: Deliverable {
                    id: "deliv-alt".to_string(),
                    name: "Alt Cut".to_string(),
                    composition_id: "comp-main".to_string(),
                    format: ExportFormat::Png,
                    width: 64,
                    height: 64,
                    copy_docs: Vec::new(),
                },
            },
        ],
    )
    .expect("tx2");
    let d2 = engine
        .commit(tx2, "2026-12-15T10:02:00Z")
        .expect("commit tx2");
    assert_eq!((d2.base_revision, d2.revision, d2.kind), (1, 2, DiffKind::Commit));
    let s2_project = engine.project().clone();
    let s2_bytes = fs::read(&doc_path).expect("s2 bytes");
    assert_ne!(s2_bytes, s1_bytes);

    // Reopen engine from disk to verify persisted history survives restarts.
    drop(engine);
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen engine");
    assert_eq!(reopened.revision(), 2);
    assert_eq!(reopened.undo_len(), 2);
    assert_eq!(reopened.redo_len(), 0);
    assert_eq!(reopened.project(), &s2_project);

    // Undo TX 2 -> exact S1.
    let u1 = reopened.undo().expect("undo tx2");
    assert_eq!((u1.base_revision, u1.revision, u1.kind), (2, 3, DiffKind::Undo));
    assert_eq!(reopened.project(), &s1_project);
    assert_eq!(fs::read(&doc_path).expect("read after undo1"), s1_bytes);

    // Undo TX 1 -> exact S0.
    let u2 = reopened.undo().expect("undo tx1");
    assert_eq!((u2.base_revision, u2.revision, u2.kind), (3, 4, DiffKind::Undo));
    assert_eq!(reopened.project(), &s0_project);
    assert_eq!(fs::read(&doc_path).expect("read after undo2"), s0_bytes);

    // Extra undo fails cleanly without advancing revision.
    assert!(matches!(reopened.undo(), Err(EngineError::NothingToUndo)));
    assert_eq!(reopened.revision(), 4);

    // Redo TX 1 -> exact S1.
    let r1 = reopened.redo().expect("redo tx1");
    assert_eq!((r1.base_revision, r1.revision, r1.kind), (4, 5, DiffKind::Redo));
    assert_eq!(reopened.project(), &s1_project);
    assert_eq!(fs::read(&doc_path).expect("read after redo1"), s1_bytes);

    // Redo TX 2 -> exact S2.
    let r2 = reopened.redo().expect("redo tx2");
    assert_eq!((r2.base_revision, r2.revision, r2.kind), (5, 6, DiffKind::Redo));
    assert_eq!(reopened.project(), &s2_project);
    assert_eq!(fs::read(&doc_path).expect("read after redo2"), s2_bytes);

    // Extra redo fails cleanly without advancing revision.
    assert!(matches!(reopened.redo(), Err(EngineError::NothingToRedo)));
    assert_eq!(reopened.revision(), 6);

    // Undo once then commit a new transaction -> redo stack clears.
    let _ = reopened.undo().expect("undo before branch");
    assert!(reopened.can_redo());
    let tx3 = Transaction::single(
        "Branch rename",
        Command::RenameDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: "Branched Poster".to_string(),
        },
    )
    .expect("tx3");
    let _ = reopened
        .commit(tx3, "2026-12-15T10:03:00Z")
        .expect("commit branch tx");
    assert!(!reopened.can_redo());
    assert_eq!(reopened.redo_len(), 0);
}

#[test]
fn corrupt_oversized_or_symlinked_undo_history_rejected_without_mutating_zonda_json() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "corrupt-history");
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let initial_doc_bytes = fs::read(&doc_path).expect("read initial zonda.json");

    // 1. Malformed history JSON fails cleanly.
    fs::write(&history_path, b"{not valid json").expect("write corrupt history");
    assert!(ProjectEngine::open(&canonical_dir).is_err());
    assert_eq!(fs::read(&doc_path).expect("zonda.json intact"), initial_doc_bytes);

    // 2. Deeply nested history JSON fails pre-decode.
    let mut deep = Vec::with_capacity(20_000);
    deep.extend(std::iter::repeat_n(b'[', 10_000));
    deep.extend(std::iter::repeat_n(b']', 10_000));
    fs::write(&history_path, &deep).expect("write deep history");
    assert!(ProjectEngine::open(&canonical_dir).is_err());
    assert_eq!(fs::read(&doc_path).expect("zonda.json intact"), initial_doc_bytes);

    // 3. Symlinked undo_history.json escaping outside project is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside-history.json");
        fs::write(&outside, b"{}").expect("write outside");
        fs::remove_file(&history_path).expect("remove old history");
        symlink(&outside, &history_path).expect("symlink history");
        assert!(ProjectEngine::open(&canonical_dir).is_err());
        assert_eq!(fs::read(&doc_path).expect("zonda.json intact"), initial_doc_bytes);
    }
}
