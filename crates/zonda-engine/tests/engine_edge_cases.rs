use std::fs;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME, Layer,
    LayerKind, MediaKind, MediaStorage, PROJECT_FILE_NAME, Page, ParseLimits, Project, SmartMedia,
    Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_engine::{
    CommandBus, EngineError, HISTORY_SCHEMA_VERSION, MAX_HISTORY_ENTRIES, ProjectEngine,
    UNDO_HISTORY_FILE_NAME,
};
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
            duration: None,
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
            copy_docs: Vec::new(),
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
    let CompositionKind::Static { pages } = &bus.project().compositions["c1"].body else {
        panic!("expected static composition");
    };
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

#[test]
fn committing_past_max_history_entries_evicts_oldest_and_reopens_cleanly() {
    // 1. In-memory CommandBus trims oldest entries once undo_stack exceeds MAX_HISTORY_ENTRIES.
    let mut bus = CommandBus::new(sample_project()).expect("bus");
    let total_commits = MAX_HISTORY_ENTRIES + 5;
    for i in 1..=total_commits {
        let tx = Transaction::single(
            format!("Rename #{i}"),
            Command::RenameDeliverable {
                deliverable_id: "d1".to_string(),
                name: format!("Name {i}"),
            },
        )
        .expect("tx");
        let diff = bus
            .commit(tx, format!("2026-12-15T10:00:{:02}Z", i % 60))
            .expect("commit past MAX_HISTORY_ENTRIES must succeed");
        assert_eq!(diff.revision, i as u64);
    }

    assert_eq!(bus.revision(), total_commits as u64);
    assert_eq!(bus.undo_len(), MAX_HISTORY_ENTRIES);
    assert_eq!(bus.undo_stack().first().expect("oldest").label, "Rename #6");
    assert_eq!(
        bus.undo_stack().last().expect("newest").label,
        format!("Rename #{total_commits}")
    );

    // 2. Disk-backed ProjectEngine at MAX_HISTORY_ENTRIES commits past the cap and reopens cleanly.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("cap-entries");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Edge Cases", "2026-12-15T10:00:00Z").expect("init");
    save_project_dir(&canonical_dir, bus.project()).expect("save project at cap");

    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let seeded_history = serde_json::json!({
        "schema_version": HISTORY_SCHEMA_VERSION,
        "revision": bus.revision(),
        "undo_stack": bus.undo_stack(),
        "redo_stack": bus.redo_stack(),
    });
    fs::write(
        &history_path,
        serde_json::to_string_pretty(&seeded_history).expect("serialize history"),
    )
    .expect("write history at cap");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open project at cap");
    assert_eq!(engine.undo_len(), MAX_HISTORY_ENTRIES);

    for step in 1..=3 {
        let next_num = total_commits + step;
        let tx = Transaction::single(
            format!("Rename #{next_num}"),
            Command::RenameDeliverable {
                deliverable_id: "d1".to_string(),
                name: format!("Name {next_num}"),
            },
        )
        .expect("tx");
        let _ = engine
            .commit(tx, "2026-12-15T11:00:00Z")
            .expect("commit past cap on disk must succeed");
    }
    assert_eq!(engine.undo_len(), MAX_HISTORY_ENTRIES);
    assert_eq!(engine.revision(), (total_commits + 3) as u64);

    // Reopen from disk and verify undo/redo still work deterministically.
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen after cap eviction");
    assert_eq!(reopened.undo_len(), MAX_HISTORY_ENTRIES);
    assert_eq!(reopened.revision(), (total_commits + 3) as u64);
    let _ = reopened.undo().expect("undo newest entry after reopen");
    assert_eq!(
        reopened.project().deliverables["d1"].name,
        format!("Name {}", total_commits + 2)
    );
    let _ = reopened.redo().expect("redo newest entry after reopen");
    assert_eq!(
        reopened.project().deliverables["d1"].name,
        format!("Name {}", total_commits + 3)
    );
}

#[test]
fn persisting_history_past_byte_limit_evicts_oldest_entries_so_project_reopens_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("cap-bytes");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Edge Cases", "2026-12-15T10:00:00Z").expect("init");
    let seeded = sample_project();
    save_project_dir(&canonical_dir, &seeded).expect("save seeded");

    // Tight byte budget: fits zonda.json and a couple of history entries, but far smaller than 12 entries.
    let limits = ParseLimits {
        max_bytes: 3072,
        max_depth: 64,
    };
    let mut engine = ProjectEngine::open_with_limits(&canonical_dir, limits).expect("open");

    for i in 1..=12 {
        let tx = Transaction::single(
            format!("Long label {i} {}", "x".repeat(60)),
            Command::RenameDeliverable {
                deliverable_id: "d1".to_string(),
                name: format!("Deliverable {i} {}", "y".repeat(60)),
            },
        )
        .expect("tx");
        let diff = engine
            .commit(tx, format!("2026-12-15T10:00:{:02}Z", i))
            .expect("commit under byte budget must succeed by trimming oldest undo entries");
        assert_eq!(diff.revision, i as u64);
    }

    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let history_size = fs::metadata(&history_path).expect("history meta").len() as usize;
    assert!(
        history_size <= limits.max_bytes,
        "persisted history ({history_size} bytes) must never exceed max_bytes ({})",
        limits.max_bytes
    );
    assert!(
        engine.undo_len() < 12 && engine.undo_len() >= 1,
        "oldest entries should be evicted while keeping recent entries (undo_len={})",
        engine.undo_len()
    );

    // Reopening with the same limits must succeed and undo/redo the newest edit cleanly.
    let mut reopened = ProjectEngine::open_with_limits(&canonical_dir, limits)
        .expect("project must reopen cleanly with same ParseLimits");
    assert_eq!(reopened.revision(), 12);
    let _ = reopened.undo().expect("undo newest entry");
    assert!(
        reopened.project().deliverables["d1"]
            .name
            .starts_with("Deliverable 11 ")
    );
    let _ = reopened.redo().expect("redo newest entry");
    assert!(
        reopened.project().deliverables["d1"]
            .name
            .starts_with("Deliverable 12 ")
    );
}

#[test]
fn bulk_byte_trim_drops_hundreds_of_small_entries_in_one_pass_for_large_commit() {
    // Seed 600 small undo entries in memory, persist near a 400 KiB budget, then commit a single
    // large 128-command transaction that forces hundreds of oldest entries to be evicted at once.
    let mut bus = CommandBus::new(sample_project()).expect("bus");
    for i in 1..=600 {
        let tx = Transaction::single(
            format!("Step {i}"),
            Command::RenameDeliverable {
                deliverable_id: "d1".to_string(),
                name: format!("Step {i}"),
            },
        )
        .expect("tx");
        let _ = bus
            .commit(tx, "2026-12-15T10:00:00Z")
            .expect("seed commit");
    }

    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("bulk-trim");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Edge Cases", "2026-12-15T10:00:00Z").expect("init");
    save_project_dir(&canonical_dir, bus.project()).expect("save seeded");

    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let seeded_history = serde_json::json!({
        "schema_version": HISTORY_SCHEMA_VERSION,
        "revision": bus.revision(),
        "undo_stack": bus.undo_stack(),
        "redo_stack": bus.redo_stack(),
    });
    let seeded_raw = serde_json::to_string_pretty(&seeded_history).expect("serialize");
    fs::write(&history_path, &seeded_raw).expect("write seeded history");

    // Set max_bytes right above the seeded history so adding a large 128-command batch must evict
    // hundreds of older entries in a single commit.
    let limits = ParseLimits {
        max_bytes: seeded_raw.len() + 256,
        max_depth: 64,
    };
    let mut engine = ProjectEngine::open_with_limits(&canonical_dir, limits).expect("open");
    assert_eq!(engine.undo_len(), 600);

    let mut big_commands = Vec::with_capacity(128);
    for idx in 0..128 {
        big_commands.push(Command::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: format!("Bulk {idx} {}", "z".repeat(120)),
        });
    }
    let big_tx = Transaction::new("Large 128-op batch", big_commands).expect("big tx");
    let diff = engine
        .commit(big_tx, "2026-12-15T11:00:00Z")
        .expect("large commit must succeed via bulk eviction");
    assert_eq!(diff.revision, 601);

    let after_size = fs::metadata(&history_path).expect("meta").len() as usize;
    assert!(after_size <= limits.max_bytes);
    assert!(
        engine.undo_len() < 500 && engine.undo_len() >= 1,
        "expected bulk eviction of oldest entries, got undo_len={}",
        engine.undo_len()
    );

    let mut reopened =
        ProjectEngine::open_with_limits(&canonical_dir, limits).expect("reopen after bulk trim");
    assert_eq!(reopened.revision(), 601);
    let _ = reopened.undo().expect("undo large batch");
    assert_eq!(reopened.project().deliverables["d1"].name, "Step 600");
    let _ = reopened.redo().expect("redo large batch");
    assert!(
        reopened.project().deliverables["d1"]
            .name
            .starts_with("Bulk 127 ")
    );
}

#[test]
fn resize_composition_and_set_project_ext_undo_redo_losslessly_for_heterogeneous_static_and_timed() {
    let mut project = Project::new("Resize & Ext", "2026-12-15T12:00:00Z").expect("project");
    project.compositions.insert(
        "static_multi".to_string(),
        Composition {
            id: "static_multi".to_string(),
            name: "Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "p1".to_string(),
                        name: "Cover".to_string(),
                        width: 800,
                        height: 600,
                        background: ColorRgba::from_u8(10, 10, 10, 255),
                        layers: Vec::new(),
                    },
                    Page {
                        id: "p2".to_string(),
                        name: "Wide Slide".to_string(),
                        width: 1200,
                        height: 900,
                        background: ColorRgba::from_u8(20, 20, 20, 255),
                        layers: Vec::new(),
                    },
                ],
            },
        },
    );
    project.compositions.insert(
        "timed_cut".to_string(),
        Composition {
            id: "timed_cut".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: zonda_doc::Timeline {
                    width: 1280,
                    height: 720,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: zonda_time::FrameRate::FPS_30,
                    duration: zonda_time::Ticks::from_seconds(5).expect("5s"),
                    tracks: Vec::new(),
                },
            },
        },
    );

    let mut bus = CommandBus::new(project).expect("bus");

    // 1. Resize heterogeneous multi-page static comp + set ext in one atomic Transaction.
    let tx1 = Transaction::new(
        "Apply 9:16 to static",
        vec![
            Command::ResizeComposition {
                composition_id: "static_multi".to_string(),
                width: 1080,
                height: 1920,
            },
            Command::SetProjectExt {
                namespace: "zonda.platform_preset.static_multi".to_string(),
                value: Some(serde_json::json!({ "preset_id": "9:16" })),
            },
        ],
    )
    .expect("tx1");
    let _ = bus.commit(tx1, "2026-12-15T12:01:00Z").expect("commit tx1");
    let pages = bus.project().compositions["static_multi"].pages();
    assert_eq!((pages[0].width, pages[0].height), (1080, 1920));
    assert_eq!((pages[1].width, pages[1].height), (1080, 1920));
    assert_eq!(
        bus.project().ext.get("zonda.platform_preset.static_multi"),
        Some(&serde_json::json!({ "preset_id": "9:16" }))
    );

    // 2. Resize timed comp + remove ext entry.
    let tx2 = Transaction::new(
        "Resize timed and clear ext",
        vec![
            Command::ResizeComposition {
                composition_id: "timed_cut".to_string(),
                width: 1080,
                height: 1350,
            },
            Command::SetProjectExt {
                namespace: "zonda.platform_preset.static_multi".to_string(),
                value: None,
            },
        ],
    )
    .expect("tx2");
    let _ = bus.commit(tx2, "2026-12-15T12:02:00Z").expect("commit tx2");
    match &bus.project().compositions["timed_cut"].body {
        CompositionKind::Timed { timeline } => {
            assert_eq!((timeline.width, timeline.height), (1080, 1350));
        }
        CompositionKind::Static { .. } => panic!("expected timed"),
    }
    assert!(
        !bus.project()
            .ext
            .contains_key("zonda.platform_preset.static_multi")
    );

    // 3. Undo both transactions: exact heterogeneous per-page dims (800x600, 1200x900) and timed (1280x720) restored!
    let _ = bus.undo().expect("undo tx2");
    match &bus.project().compositions["timed_cut"].body {
        CompositionKind::Timed { timeline } => {
            assert_eq!((timeline.width, timeline.height), (1280, 720));
        }
        CompositionKind::Static { .. } => panic!("expected timed"),
    }
    assert!(
        bus.project()
            .ext
            .contains_key("zonda.platform_preset.static_multi")
    );

    let _ = bus.undo().expect("undo tx1");
    let reverted_pages = bus.project().compositions["static_multi"].pages();
    assert_eq!((reverted_pages[0].width, reverted_pages[0].height), (800, 600));
    assert_eq!((reverted_pages[1].width, reverted_pages[1].height), (1200, 900));
    assert!(bus.project().ext.is_empty());

    // 4. Redo restores both cleanly.
    let _ = bus.redo().expect("redo tx1");
    let _ = bus.redo().expect("redo tx2");
    match &bus.project().compositions["timed_cut"].body {
        CompositionKind::Timed { timeline } => {
            assert_eq!((timeline.width, timeline.height), (1080, 1350));
        }
        CompositionKind::Static { .. } => panic!("expected timed"),
    }
}
