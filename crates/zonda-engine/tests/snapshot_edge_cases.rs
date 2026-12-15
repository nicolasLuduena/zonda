use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::{Connection, params};
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, DocError, ExportFormat,
    INTERNALS_DIR_NAME, MediaKind, MediaStorage, PROJECT_FILE_NAME, Page, ParseLimits, Project,
    SmartMedia, Timeline, Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir,
    sha256_bytes,
};
use zonda_engine::{
    CommandBus, EngineError, HISTORY_DB_FILE_NAME, MAX_SNAPSHOT_LABEL_BYTES, ProjectEngine,
    SNAPSHOT_DB_SCHEMA_VERSION, SnapshotKind,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};

fn make_empty_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let dir = tmp.path().join(name);
    init_project_in_dir(&dir, "Edge Studio", "2026-12-15T09:00:00Z").expect("init project")
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(raw).expect("write gzip");
    enc.finish().expect("finish gzip")
}

#[test]
fn lying_gzip_bomb_tampered_sha256_mismatched_lengths_and_bad_schema_rejected_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = make_empty_project(&tmp, "tamper");
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let snap = engine
        .create_named_snapshot("Baseline", "2026-12-15T09:01:00Z")
        .expect("create snap");
    let pre_doc = fs::read(&doc_path).expect("pre doc");

    // 1. Lying gzip bomb: declared uncompressed_bytes is tiny (64) while stream expands to 256 KiB.
    let bomb = gzip_bytes(&vec![b'a'; 256 * 1024]);
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = 64 WHERE snapshot_id = ?3",
            params![bomb.as_slice(), bomb.len() as i64, &snap.snapshot_id],
        )
        .expect("inject lying bomb");
    }
    let tight = ParseLimits {
        max_bytes: 32 * 1024,
        max_depth: 64,
    };
    let mut tight_engine =
        ProjectEngine::open_with_limits(&canonical_dir, tight).expect("open tight");
    let err = tight_engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("lying gzip bomb must fail");
    assert!(
        matches!(err, EngineError::Doc(DocError::FileTooLarge { .. })),
        "expected FileTooLarge for lying gzip bomb, got: {err:?}"
    );
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);

    // 2. Valid gzip + valid Project JSON, but wrong payload_sha256.
    let valid_json = engine.project().to_json_pretty().expect("json");
    let valid_gz = gzip_bytes(valid_json.as_bytes());
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = ?3, payload_sha256 = ?4 WHERE snapshot_id = ?5",
            params![
                valid_gz.as_slice(),
                valid_gz.len() as i64,
                valid_json.len() as i64,
                "0".repeat(64),
                &snap.snapshot_id,
            ],
        )
        .expect("tamper sha256");
    }
    let err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("wrong sha256 must fail");
    assert!(matches!(err, EngineError::CorruptSnapshot { .. }));
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);

    // 3. Valid gzip + matching sha256, but invalid Project JSON (unknown field).
    let bad_json = br#"{"schema_version":1,"title":"Bad","created_at":"2026-12-15T09:00:00Z","updated_at":"2026-12-15T09:00:00Z","unknown_field":true}"#;
    let bad_gz = gzip_bytes(bad_json);
    let bad_sha = sha256_bytes(bad_json);
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = ?3, payload_sha256 = ?4 WHERE snapshot_id = ?5",
            params![
                bad_gz.as_slice(),
                bad_gz.len() as i64,
                bad_json.len() as i64,
                &bad_sha,
                &snap.snapshot_id,
            ],
        )
        .expect("inject invalid project json");
    }
    let err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("invalid project json in snapshot must fail");
    assert!(matches!(err, EngineError::Doc(DocError::MalformedJson { .. })));
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);

    // 4. Mismatched compressed_bytes metadata fails cleanly.
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET compressed_bytes = ?1 WHERE snapshot_id = ?2",
            params![(bad_gz.len() + 1) as i64, &snap.snapshot_id],
        )
        .expect("tamper compressed_bytes");
    }
    let err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("compressed_bytes mismatch must fail");
    assert!(matches!(err, EngineError::CorruptSnapshot { .. }));

    // 5. Unsupported schema_version in history_meta fails cleanly with UnsupportedSnapshotDbVersion.
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE history_meta SET value = '99' WHERE key = 'schema_version'",
            [],
        )
        .expect("bump schema version");
    }
    let err = engine
        .list_snapshots()
        .expect_err("unsupported schema_version must fail");
    assert!(matches!(
        err,
        EngineError::UnsupportedSnapshotDbVersion {
            found: 99,
            expected
        } if expected == SNAPSHOT_DB_SCHEMA_VERSION
    ));
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);
}

#[test]
fn label_and_timestamp_validation_and_sidecar_symlink_guards_work() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = make_empty_project(&tmp, "validation");
    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");

    // Over-length label rejected.
    let too_long = "x".repeat(MAX_SNAPSHOT_LABEL_BYTES + 1);
    assert!(
        engine
            .create_named_snapshot(too_long, "2026-12-15T09:05:00Z")
            .is_err()
    );
    // Exact max length label accepted.
    let exact_max = "x".repeat(MAX_SNAPSHOT_LABEL_BYTES);
    let ok = engine
        .create_named_snapshot(exact_max, "2026-12-15T09:05:00Z")
        .expect("max length label should succeed");
    assert_eq!(ok.label.len(), MAX_SNAPSHOT_LABEL_BYTES);

    // Control chars in label or timestamp rejected.
    assert!(
        engine
            .create_named_snapshot("bad\nlabel", "2026-12-15T09:06:00Z")
            .is_err()
    );
    assert!(
        engine
            .create_named_snapshot("ok label", "   ")
            .is_err()
    );
    assert!(
        engine
            .create_named_snapshot("ok label", "2026-12-15T09:06:00Z\0")
            .is_err()
    );

    // Symlinked SQLite sidecar escaping .zonda/ is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside-wal");
        fs::write(&outside, b"evil").expect("write outside");
        let sidecar = canonical_dir
            .join(INTERNALS_DIR_NAME)
            .join("history.db-wal");
        symlink(&outside, &sidecar).expect("symlink sidecar");
        assert!(engine.list_snapshots().is_err());
        assert!(
            engine
                .create_named_snapshot("Blocked by sidecar", "2026-12-15T09:07:00Z")
                .is_err()
        );
    }
}

#[test]
fn restore_document_in_multi_command_tx_with_new_timestamp_undoes_and_redoes_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = make_empty_project(&tmp, "multi-cmd-restore");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Original".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");

    let mut bus = CommandBus::new(project.clone()).expect("bus");
    let mut target = project.clone();
    target.title = "Restored Title".to_string();

    // Commit RestoreDocument + RenameDeliverable in one atomic Transaction with a brand-new timestamp.
    let tx = Transaction::new(
        "Restore and rename",
        vec![
            Command::RestoreDocument {
                document: Box::new(target),
                copy_docs: BTreeMap::new(),
            },
            Command::RenameDeliverable {
                deliverable_id: "deliv-1".to_string(),
                name: "Renamed After Restore".to_string(),
            },
        ],
    )
    .expect("tx");
    let d1 = bus
        .commit(tx, "2026-12-15T12:34:56Z")
        .expect("commit multi-command restore");
    assert_eq!(d1.revision, 1);
    assert_eq!(bus.project().title, "Restored Title");
    assert_eq!(
        bus.project().deliverables["deliv-1"].name,
        "Renamed After Restore"
    );
    assert_eq!(bus.project().updated_at, "2026-12-15T12:34:56Z");

    let after_commit = bus.project().clone();

    // Undo reverts both commands back to original project including original updated_at.
    let _ = bus.undo().expect("undo multi-command restore");
    assert_eq!(bus.project(), &project);

    // Redo reapplies both commands back to after_commit including new updated_at.
    let _ = bus.redo().expect("redo multi-command restore");
    assert_eq!(bus.project(), &after_commit);
}

#[test]
fn timed_composition_with_exact_ticks_roundtrips_through_snapshot_and_restore() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = make_empty_project(&tmp, "timed-snapshot");

    project.media.insert(
        "vid-1".to_string(),
        SmartMedia {
            id: "vid-1".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/clip.mp4".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 4096,
            width: 320,
            height: 240,
            duration: None,
        },
    );
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(10, 10, 10, 255),
                    frame_rate: FrameRate::FPS_24,
                    duration: Ticks::from_seconds(5).expect("5s"),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Intro".to_string(),
                            media_id: "vid-1".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::from_millis(250).expect("250ms"),
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 120.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel V1".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save timed project");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open");
    let snap = engine
        .create_named_snapshot("Timed V1", "2026-12-15T14:00:00Z")
        .expect("snap timed");
    assert_eq!(snap.kind, SnapshotKind::Named);

    let tx = Transaction::single(
        "Rename reel",
        Command::RenameDeliverable {
            deliverable_id: "deliv-reel".to_string(),
            name: "Reel V2".to_string(),
        },
    )
    .expect("tx");
    let _ = engine.commit(tx, "2026-12-15T14:05:00Z").expect("commit");
    assert_eq!(engine.project().deliverables["deliv-reel"].name, "Reel V2");

    let _ = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore timed");
    assert_eq!(engine.project(), &project);
}

#[test]
fn restore_document_and_document_replaced_roundtrip_json_and_reject_invalid_doc() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, project) = make_empty_project(&tmp, "proto-roundtrip");

    let tx = Transaction::single(
        "Restore full document",
        Command::RestoreDocument {
            document: Box::new(project.clone()),
            copy_docs: BTreeMap::new(),
        },
    )
    .expect("build tx");
    let json = tx.to_json_pretty().expect("serialize tx");
    let decoded = Transaction::from_json_str(&json).expect("deserialize tx");
    assert_eq!(decoded, tx);

    let mut bus = CommandBus::new(project.clone()).expect("bus");
    let diff = bus
        .commit(tx, "2026-12-15T15:00:00Z")
        .expect("commit restore doc");
    let diff_json = diff.to_json_pretty().expect("serialize diff");
    let decoded_diff =
        zonda_proto::DocumentDiff::from_json_str(&diff_json).expect("deserialize diff");
    assert_eq!(decoded_diff, diff);

    // Invalid Project inside RestoreDocument (bad schema_version) fails validation on decode.
    let mut bad_project = project;
    bad_project.schema_version = 999;
    let bad_tx = Transaction {
        label: "Bad restore".to_string(),
        commands: vec![Command::RestoreDocument {
            document: Box::new(bad_project),
            copy_docs: BTreeMap::new(),
        }],
    };
    assert!(bad_tx.validate().is_err());
}

#[test]
fn oversized_blob_and_excessive_row_count_in_tampered_db_fail_bounded() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = make_empty_project(&tmp, "dos-bounds");
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open");
    let snap = engine
        .create_named_snapshot("Small", "2026-12-15T16:00:00Z")
        .expect("snap");

    // Plant a compressed blob larger than tight max_bytes directly in SQLite.
    let big_blob = vec![0x42u8; 40 * 1024];
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2 WHERE snapshot_id = ?3",
            params![big_blob.as_slice(), big_blob.len() as i64, &snap.snapshot_id],
        )
        .expect("plant oversized blob");
    }

    let tight = ParseLimits {
        max_bytes: 16 * 1024,
        max_depth: 64,
    };
    let mut tight_engine =
        ProjectEngine::open_with_limits(&canonical_dir, tight).expect("open tight");
    let err = tight_engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("oversized blob must fail pre-fetch");
    assert!(
        matches!(err, EngineError::Doc(DocError::FileTooLarge { .. })),
        "expected FileTooLarge for oversized blob, got: {err:?}"
    );

    // Exceed MAX_SNAPSHOTS directly in SQLite and verify list_snapshots rejects boundedly.
    {
        let conn = Connection::open(&db_path).expect("open db");
        let tx = conn.unchecked_transaction().expect("begin tx");
        for seq in 2..=(zonda_engine::MAX_SNAPSHOTS as i64 + 5) {
            tx.execute(
                "INSERT INTO snapshots (
                    seq, snapshot_id, label, kind, created_at, revision,
                    compression, uncompressed_bytes, compressed_bytes, payload_sha256, payload_compressed
                ) VALUES (?1, ?2, 'Flood', 'auto', '2026-12-15T16:01:00Z', 0, 'gzip', 10, 4, ?3, X'1F8B0800')",
                params![seq, format!("snap-{seq:06}"), "a".repeat(64)],
            )
            .expect("insert flood row");
        }
        tx.commit().expect("commit flood");
    }
    let list_err = engine
        .list_snapshots()
        .expect_err("list_snapshots must reject > MAX_SNAPSHOTS rows");
    assert!(matches!(list_err, EngineError::CorruptSnapshot { .. }));
}

#[test]
fn restore_refuses_file_too_large_without_mutating_doc_or_wiping_undo_history_and_uses_2x_not_4x() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = make_empty_project(&tmp, "restore-undo-budget");

    // Build a medium project (~4 KiB JSON) so 2x fits in 12 KiB while 4x would exceed 16 KiB.
    project.media.insert(
        "m1".to_string(),
        SmartMedia {
            id: "m1".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/m1.png".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 256,
            width: 64,
            height: 64,
            duration: None,
        },
    );
    let mut layers = Vec::new();
    for idx in 0..12 {
        layers.push(zonda_doc::Layer {
            id: format!("layer-{idx:02}"),
            name: format!("Layer {idx:02} {}", "k".repeat(40)),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: idx as f32 * 10.0,
                y: idx as f32 * 5.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: zonda_doc::LayerKind::Image {
                media_id: "m1".to_string(),
            },
        });
    }
    project.compositions.insert(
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
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers,
                }],
            },
        },
    );
    project.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "Original Poster".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded");

    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(zonda_engine::UNDO_HISTORY_FILE_NAME);
    let doc_len = fs::metadata(&doc_path).expect("doc meta").len() as usize;

    // 1. Tight limit: fits zonda.json and small edits, but cannot fit even a single 2x restore entry.
    let too_tight_limits = ParseLimits {
        max_bytes: doc_len + (doc_len / 2),
        max_depth: 64,
    };
    let mut engine =
        ProjectEngine::open_with_limits(&canonical_dir, too_tight_limits).expect("open tight");
    let snap = engine
        .create_named_snapshot("Clean S0", "2026-12-15T17:00:00Z")
        .expect("create snap");

    let tx = Transaction::single(
        "Small rename",
        Command::RenameDeliverable {
            deliverable_id: "d1".to_string(),
            name: "Edited Poster".to_string(),
        },
    )
    .expect("tx");
    let _ = engine
        .commit(tx, "2026-12-15T17:01:00Z")
        .expect("commit small rename");
    assert_eq!(engine.undo_len(), 1);

    let pre_project = engine.project().clone();
    let pre_rev = engine.revision();
    let pre_doc = fs::read(&doc_path).expect("read pre doc");
    let pre_hist = fs::read(&history_path).expect("read pre hist");

    // Restoring when the restore entry alone exceeds max_bytes MUST fail with FileTooLarge
    // without mutating zonda.json or silently wiping existing undo history.
    let err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("oversized restore entry must fail");
    assert!(
        matches!(err, EngineError::Doc(DocError::FileTooLarge { .. })),
        "expected FileTooLarge, got: {err:?}"
    );
    assert_eq!(engine.project(), &pre_project);
    assert_eq!(engine.revision(), pre_rev);
    assert_eq!(engine.undo_len(), 1, "existing undo history must not be wiped");
    assert_eq!(fs::read(&doc_path).expect("doc intact"), pre_doc);
    assert_eq!(fs::read(&history_path).expect("hist intact"), pre_hist);

    // 2. Budget allowing ~3x doc_len (fits 2x restore entry cleanly, would have failed under 4x!).
    let two_x_limits = ParseLimits {
        max_bytes: doc_len * 3,
        max_depth: 64,
    };
    let mut engine_2x =
        ProjectEngine::open_with_limits(&canonical_dir, two_x_limits).expect("open 2x");
    let restore_diff = engine_2x
        .restore_snapshot(&snap.snapshot_id)
        .expect("2x restore entry must fit within 3x doc_len budget");
    assert_eq!(restore_diff.revision, 2);
    assert!(engine_2x.can_undo(), "restore must remain undoable");

    let persisted_hist = fs::read_to_string(&history_path).expect("read persisted history");
    assert!(
        !persisted_hist.contains("\"inverse_ops\""),
        "derivable inverse_ops should be omitted from undo_history.json"
    );
    assert!(
        persisted_hist.len() <= two_x_limits.max_bytes,
        "persisted history ({}) must fit under 3x doc_len ({})",
        persisted_hist.len(),
        two_x_limits.max_bytes
    );

    // Reopen from disk and verify undo -> Edited Poster, redo -> Original Poster.
    drop(engine_2x);
    let mut reopened =
        ProjectEngine::open_with_limits(&canonical_dir, two_x_limits).expect("reopen 2x");
    let _ = reopened.undo().expect("undo restore");
    assert_eq!(reopened.project().deliverables["d1"].name, "Edited Poster");
    let _ = reopened.redo().expect("redo restore");
    assert_eq!(reopened.project().deliverables["d1"].name, "Original Poster");
}

#[test]
fn history_entry_supports_legacy_explicit_inverse_ops_and_rejects_omitted_non_invertible_ops() {
    let legacy_json = serde_json::json!({
        "label": "Legacy rename",
        "forward_ops": [{
            "op": "deliverable_renamed",
            "deliverable_id": "d1",
            "old_name": "Old",
            "new_name": "New"
        }],
        "inverse_ops": [{
            "op": "deliverable_renamed",
            "deliverable_id": "d1",
            "old_name": "New",
            "new_name": "Old"
        }],
        "previous_updated_at": "2026-12-15T10:00:00Z",
        "next_updated_at": "2026-12-15T10:01:00Z"
    });
    let legacy_entry: zonda_engine::HistoryEntry =
        serde_json::from_value(legacy_json).expect("deserialize legacy entry");
    legacy_entry.validate().expect("legacy entry with explicit inverse_ops must validate");
    assert_eq!(
        legacy_entry
            .resolved_inverse_ops()
            .expect("resolve legacy inverse")
            .len(),
        1
    );

    // Omitting inverse_ops for a non-invertible op (DeliverableRemoved) must fail validation.
    let invalid_omitted = zonda_engine::HistoryEntry {
        label: "Missing inverse".to_string(),
        forward_ops: vec![zonda_proto::DiffOp::DeliverableRemoved {
            deliverable_id: "d1".to_string(),
        }],
        inverse_ops: Vec::new(),
        previous_updated_at: "2026-12-15T10:00:00Z".to_string(),
        next_updated_at: "2026-12-15T10:01:00Z".to_string(),
    };
    assert!(matches!(
        invalid_omitted.validate(),
        Err(EngineError::CorruptHistory { .. })
    ));
}
