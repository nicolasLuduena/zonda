use std::fs;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME, Layer,
    LayerKind, MediaKind, MediaStorage, PROJECT_FILE_NAME, Page, ParseLimits, Project, SmartMedia,
    Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, Transaction};

fn sample_project() -> Project {
    let mut project = Project::new("Edge Cases", "2026-12-15T10:00:00Z").expect("new project");
    project.media.insert(
        "m1".to_string(),
        SmartMedia {
            id: "m1".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/quad.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 120,
            width: 32,
            height: 32,
        },
    );
    project.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers: vec![
                        Layer {
                            id: "l1".to_string(),
                            name: "L1".to_string(),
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
                        },
                        Layer {
                            id: "l2".to_string(),
                            name: "L2".to_string(),
                            visible: true,
                            locked: true,
                            opacity: 0.72,
                            transform: Transform2D {
                                x: 50.0,
                                y: 60.0,
                                scale_x: 1.35,
                                scale_y: 0.9,
                                rotation_deg: 27.5,
                            },
                            content: LayerKind::Image {
                                media_id: "m1".to_string(),
                            },
                        },
                    ],
                }],
            },
        },
    );
    project.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "Main PNG".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
        },
    );
    project
}

#[test]
fn locked_layer_rejects_reorder_allows_visibility_and_can_be_unlocked() {
    let mut bus = CommandBus::new(sample_project()).expect("bus");

    let reorder_locked = Transaction::single(
        "Reorder locked",
        Command::ReorderLayer {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer_id: "l2".to_string(),
            to_index: 0,
        },
    )
    .expect("tx");
    assert!(matches!(
        bus.commit(reorder_locked, "2026-12-15T10:01:00Z"),
        Err(EngineError::LayerLocked { ref layer_id }) if layer_id == "l2"
    ));

    // Visibility toggle on a locked layer is permitted.
    let hide_locked = Transaction::single(
        "Hide locked",
        Command::SetLayerVisibility {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer_id: "l2".to_string(),
            visible: false,
        },
    )
    .expect("tx");
    let diff = bus
        .commit(hide_locked, "2026-12-15T10:02:00Z")
        .expect("visibility toggle succeeds on locked layer");
    assert_eq!(diff.revision, 1);

    // Unlock and reorder in one transaction succeeds and undoes cleanly back to locked state.
    let unlock_reorder = Transaction::new(
        "Unlock and reorder",
        vec![
            Command::SetLayerLock {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l2".to_string(),
                locked: false,
            },
            Command::ReorderLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer_id: "l2".to_string(),
                to_index: 0,
            },
        ],
    )
    .expect("tx");
    let _ = bus
        .commit(unlock_reorder, "2026-12-15T10:03:00Z")
        .expect("unlock + reorder");
    let _ = bus.undo().expect("undo unlock + reorder");
    let CompositionKind::Static { pages } = &bus.project().compositions["c1"].body;
    assert_eq!(pages[0].layers[1].id, "l2");
    assert!(pages[0].layers[1].locked);
}

#[test]
fn add_layer_bounds_duplicate_id_and_revision_overflow_fail_atomically() {
    let mut bus = CommandBus::new(sample_project()).expect("bus");
    let pre = bus.project().clone();

    let new_layer = Layer {
        id: "l3".to_string(),
        name: "L3".to_string(),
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
            media_id: "m1".to_string(),
        },
    };

    // Out-of-bounds AddLayer index.
    let oob_add = Transaction::single(
        "OOB add",
        Command::AddLayer {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer: new_layer.clone(),
            index: Some(3),
        },
    )
    .expect("tx");
    assert!(matches!(
        bus.commit(oob_add, "2026-12-15T10:01:00Z"),
        Err(EngineError::IndexOutOfBounds { index: 3, len: 2 })
    ));
    assert_eq!(bus.project(), &pre);

    // Duplicate layer ID within the same multi-command transaction.
    let dup_in_tx = Transaction::new(
        "Dup in same tx",
        vec![
            Command::AddLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer: new_layer.clone(),
                index: Some(0),
            },
            Command::AddLayer {
                composition_id: "c1".to_string(),
                page_id: "p1".to_string(),
                layer: new_layer,
                index: None,
            },
        ],
    )
    .expect("tx");
    assert!(matches!(
        bus.commit(dup_in_tx, "2026-12-15T10:02:00Z"),
        Err(EngineError::DuplicateId { kind: "layer", ref id }) if id == "l3"
    ));
    assert_eq!(bus.project(), &pre);
    assert_eq!(bus.revision(), 0);

    // Empty timestamp fails atomically.
    let ok_tx = Transaction::single(
        "Rename",
        Command::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: "Renamed".to_string(),
        },
    )
    .expect("tx");
    assert!(bus.commit(ok_tx.clone(), "   ").is_err());
    assert_eq!(bus.project(), &pre);
    assert_eq!(bus.revision(), 0);

    // Revision overflow at u64::MAX fails cleanly without panicking.
    let mut maxed = CommandBus::from_parts(sample_project(), u64::MAX, vec![], vec![]).expect("bus");
    assert!(matches!(
        maxed.commit(ok_tx, "2026-12-15T10:03:00Z"),
        Err(EngineError::RevisionOverflow)
    ));
    assert_eq!(maxed.revision(), u64::MAX);
}

#[test]
fn non_power_of_two_f32_transforms_and_diverged_disk_state_handled_deterministically() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("f32-and-diverge");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Edge Cases", "2026-12-15T10:00:00Z").expect("init");
    let seeded = sample_project();
    save_project_dir(&canonical_dir, &seeded).expect("save seeded");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open");
    let tx = Transaction::single(
        "Fractional transform",
        Command::TransformLayer {
            composition_id: "c1".to_string(),
            page_id: "p1".to_string(),
            layer_id: "l1".to_string(),
            transform: Transform2D {
                x: 123.456,
                y: -78.901,
                scale_x: 1.35,
                scale_y: 0.72,
                rotation_deg: 27.5,
            },
        },
    )
    .expect("tx");
    let _ = engine
        .commit(tx, "2026-12-15T10:01:00Z")
        .expect("commit fractional transform");

    // Reopen across JSON serialization and undo/redo cleanly.
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen");
    let _ = reopened.undo().expect("undo fractional transform");
    assert_eq!(reopened.project(), &seeded);
    let _ = reopened.redo().expect("redo fractional transform");

    // Externally mutate zonda.json so deliverable name diverges from history.
    let mut external = reopened.project().clone();
    external.deliverables.get_mut("d1").expect("d1").name = "Externally Edited".to_string();
    let _ = engine;
    let tx2 = Transaction::single(
        "Rename d1",
        Command::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: "Engine Rename".to_string(),
        },
    )
    .expect("tx2");
    let _ = reopened
        .commit(tx2, "2026-12-15T10:02:00Z")
        .expect("commit rename");
    save_project_dir(&canonical_dir, &external).expect("clobber externally");
    let clobbered_bytes = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read clobbered");

    let mut diverged = ProjectEngine::open(&canonical_dir).expect("open diverged");
    assert!(matches!(
        diverged.undo(),
        Err(EngineError::CorruptHistory { .. })
    ));
    assert_eq!(
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("zonda.json intact"),
        clobbered_bytes
    );

    // Oversized undo_history.json rejected under custom limits without panicking.
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    assert!(history_path.is_file());
    let strict_err = ProjectEngine::open_with_limits(
        &canonical_dir,
        ParseLimits {
            max_bytes: 64,
            max_depth: 64,
        },
    )
    .expect_err("strict max_bytes must fail");
    let _ = strict_err;

    // If undo_history.json is obstructed by a directory before commit, commit fails without touching zonda.json.
    let mut active = ProjectEngine::open(&canonical_dir).expect("reopen active");
    let before_doc = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");
    fs::remove_file(&history_path).expect("rm history file");
    fs::create_dir(&history_path).expect("obstruct history with directory");
    let blocked_tx = Transaction::single(
        "Blocked commit",
        Command::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: "Should Not Write".to_string(),
        },
    )
    .expect("tx");
    assert!(matches!(
        active.commit(blocked_tx, "2026-12-15T10:05:00Z"),
        Err(EngineError::CorruptHistory { .. })
    ));
    assert_eq!(
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("zonda.json untouched"),
        before_doc
    );
}
