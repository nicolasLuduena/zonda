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
