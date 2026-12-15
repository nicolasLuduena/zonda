use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME, Layer,
    LayerKind, PROJECT_FILE_NAME, Page, ParseLimits, Project, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir, sha256_file,
};
use zonda_engine::{
    EngineError, HISTORY_DB_FILE_NAME, ProjectEngine, SnapshotKind, SnapshotMetadata,
    UNDO_HISTORY_FILE_NAME,
};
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

fn make_layer(id: &str, name: &str, x: f32, y: f32, rotation_deg: f32) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity: 0.9,
        transform: Transform2D {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg,
        },
        content: LayerKind::Image {
            media_id: "media-quad".to_string(),
        },
    }
}

fn seed_project_dir(tmp: &TempDir, name: &str, layer_count: usize) -> (PathBuf, Project, PathBuf) {
    let source_dir = tmp.path().join(format!("{name}-source"));
    fs::create_dir_all(&source_dir).expect("create source dir");
    let external_source = source_dir.join("external_quad.png");
    fs::copy(fixture_quad_path(), &external_source).expect("copy fixture to external source");

    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A4 Snapshot Studio", "2026-12-15T10:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &external_source, "media-quad", None)
        .expect("import fixture quad");
    project.media.insert(media.id.clone(), media);

    let mut layers = Vec::with_capacity(layer_count);
    for idx in 0..layer_count {
        let id = format!("layer-{idx:03}");
        let label = format!("Layer {idx:03} — Campaign Overlay");
        let x = 32.0 + (idx as f32) * 7.5;
        let y = 24.0 + (idx as f32) * 3.25;
        let rot = ((idx * 17) % 360) as f32;
        layers.push(make_layer(&id, &label, x, y, rot));
    }

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1920,
                    height: 1080,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers,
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
            width: 1920,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project, external_source)
}

#[test]
fn named_and_auto_snapshots_persist_compressed_in_history_db_across_restarts() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _seeded, _) = seed_project_dir(&tmp, "persist-restart", 3);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    // Opening and listing before any snapshot returns empty without creating history.db.
    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    assert!(engine.list_snapshots().expect("list empty").is_empty());
    assert!(
        !db_path.exists(),
        "listing snapshots on a fresh project should not create history.db"
    );

    // Create a named snapshot at revision 0.
    let snap1: SnapshotMetadata = engine
        .create_named_snapshot("Initial layout", "2026-12-15T10:01:00Z")
        .expect("create named snapshot");
    assert!(!snap1.snapshot_id.is_empty());
    assert_eq!(snap1.label, "Initial layout");
    assert_eq!(snap1.kind, SnapshotKind::Named);
    assert_eq!(snap1.created_at, "2026-12-15T10:01:00Z");
    assert_eq!(snap1.revision, 0);
    assert!(snap1.compressed_bytes > 0);
    assert!(snap1.uncompressed_bytes > 0);
    assert!(
        snap1.compressed_bytes < snap1.uncompressed_bytes,
        "snapshot payload must be compressed ({} vs {})",
        snap1.compressed_bytes,
        snap1.uncompressed_bytes
    );
    assert_eq!(snap1.payload_sha256.len(), 64);

    // Verify SQLite file exists at <project>/.zonda/history.db with valid SQLite header.
    let db_bytes = fs::read(&db_path).expect("read history.db");
    assert!(
        db_bytes.starts_with(b"SQLite format 3\0"),
        "history.db must be a valid SQLite 3 database"
    );

    // Commit a Transaction so revision advances to 1.
    let tx = Transaction::single(
        "Rename deliverable",
        Command::RenameDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: "Poster V2".to_string(),
        },
    )
    .expect("tx");
    let diff = engine
        .commit(tx, "2026-12-15T10:02:00Z")
        .expect("commit tx");
    assert_eq!(diff.revision, 1);

    // Create an auto-labeled snapshot at revision 1.
    let snap2 = engine
        .create_auto_snapshot(None, "2026-12-15T10:03:00Z")
        .expect("create auto snapshot");
    assert_ne!(snap2.snapshot_id, snap1.snapshot_id);
    assert_eq!(snap2.kind, SnapshotKind::Auto);
    assert!(!snap2.label.trim().is_empty());
    assert_eq!(snap2.created_at, "2026-12-15T10:03:00Z");
    assert_eq!(snap2.revision, 1);
    assert_ne!(snap2.payload_sha256, snap1.payload_sha256);

    // Create an auto snapshot with an explicit label (for future AI turn checkpoints).
    let snap3 = engine
        .create_auto_snapshot(Some("AI turn: adjust hero"), "2026-12-15T10:04:00Z")
        .expect("create custom auto snapshot");
    assert_eq!(snap3.kind, SnapshotKind::Auto);
    assert_eq!(snap3.label, "AI turn: adjust hero");
    assert_eq!(snap3.revision, 1);

    // Simulate full process restart by dropping and reopening ProjectEngine.
    drop(engine);
    let reopened = ProjectEngine::open(&canonical_dir).expect("reopen engine");
    let listed = reopened.list_snapshots().expect("list after restart");
    assert_eq!(listed.len(), 3);
    // Newest first.
    assert_eq!(listed[0], snap3);
    assert_eq!(listed[1], snap2);
    assert_eq!(listed[2], snap1);

    let fetched = reopened
        .get_snapshot(&snap1.snapshot_id)
        .expect("get snap1 after restart");
    assert_eq!(fetched, snap1);
}

#[test]
fn fifty_layer_project_compresses_to_at_most_64_kb_per_snapshot_row() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _seeded, _) = seed_project_dir(&tmp, "fifty-layers", 50);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let meta = engine
        .create_named_snapshot("50-layer fixture", "2026-12-15T11:00:00Z")
        .expect("create 50-layer snapshot");

    const MAX_COMPRESSED_BYTES: u64 = 64 * 1024;
    assert!(
        meta.compressed_bytes <= MAX_COMPRESSED_BYTES,
        "50-layer snapshot compressed_bytes={} exceeded 64 KB bound ({MAX_COMPRESSED_BYTES})",
        meta.compressed_bytes
    );
    assert!(
        meta.compressed_bytes < meta.uncompressed_bytes,
        "50-layer snapshot must actually compress ({} vs {})",
        meta.compressed_bytes,
        meta.uncompressed_bytes
    );

    // Inspect SQLite row directly to verify stored BLOB length matches and is <= 64 KB.
    let conn = Connection::open(&db_path).expect("open history.db directly");
    let (stored_len, stored_meta_len): (i64, i64) = conn
        .query_row(
            "SELECT LENGTH(payload_compressed), compressed_bytes FROM snapshots WHERE snapshot_id = ?1",
            [&meta.snapshot_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("query snapshot row length");
    assert_eq!(stored_len as u64, meta.compressed_bytes);
    assert_eq!(stored_meta_len as u64, meta.compressed_bytes);
    assert!(
        (stored_len as u64) <= MAX_COMPRESSED_BYTES,
        "stored SQLite BLOB length {stored_len} exceeded 64 KB"
    );
}

#[test]
fn restore_reverts_zonda_json_atomically_is_undoable_and_preserves_media_checksums_and_mtimes() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _, external_source) = seed_project_dir(&tmp, "restore-atomic", 2);
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let asset_path = canonical_dir.join("assets").join("external_quad.png");

    let initial_asset_sha = sha256_file(&asset_path).expect("asset sha256");
    let initial_asset_mtime = fs::metadata(&asset_path)
        .expect("asset metadata")
        .modified()
        .expect("asset mtime");
    let initial_source_sha = sha256_file(&external_source).expect("source sha256");
    let initial_source_mtime = fs::metadata(&external_source)
        .expect("source metadata")
        .modified()
        .expect("source mtime");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let s0_project = engine.project().clone();
    let s0_bytes = fs::read(&doc_path).expect("read s0 zonda.json");

    let snap0 = engine
        .create_named_snapshot("Clean S0", "2026-12-15T12:00:00Z")
        .expect("create snap0");

    // Mutate project across multiple transactions.
    let tx1 = Transaction::new(
        "Mutate poster and layers",
        vec![
            Command::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster Mutated".to_string(),
            },
            Command::TransformLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-000".to_string(),
                transform: Transform2D {
                    x: 500.0,
                    y: 400.0,
                    scale_x: 2.0,
                    scale_y: 0.5,
                    rotation_deg: 45.0,
                },
            },
            Command::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: make_layer("layer-extra", "Extra Layer", 10.0, 20.0, 15.0),
                index: None,
            },
        ],
    )
    .expect("tx1");
    let d1 = engine
        .commit(tx1, "2026-12-15T12:05:00Z")
        .expect("commit tx1");
    assert_eq!(d1.revision, 1);

    let s1_project = engine.project().clone();
    let s1_bytes = fs::read(&doc_path).expect("read s1 zonda.json");
    assert_ne!(s1_bytes, s0_bytes);

    // Wait briefly so any unintended write to media files would change mtime.
    std::thread::sleep(Duration::from_millis(20));

    // Restore snap0 via atomic Transaction.
    let restore_diff = engine
        .restore_snapshot(&snap0.snapshot_id)
        .expect("restore snap0");
    assert_eq!(restore_diff.base_revision, 1);
    assert_eq!(restore_diff.revision, 2);
    assert_eq!(restore_diff.kind, DiffKind::Commit);
    assert_eq!(engine.revision(), 2);
    assert_eq!(engine.project(), &s0_project);
    assert_eq!(
        fs::read(&doc_path).expect("read restored zonda.json"),
        s0_bytes,
        "restored zonda.json must match exact captured state byte-for-byte"
    );

    // Reopen from disk and verify undo reverts the restore back to S1, and redo returns to S0.
    drop(engine);
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen after restore");
    assert_eq!(reopened.revision(), 2);
    assert_eq!(reopened.project(), &s0_project);

    let undo_diff = reopened.undo().expect("undo snapshot restore");
    assert_eq!(
        (undo_diff.base_revision, undo_diff.revision, undo_diff.kind),
        (2, 3, DiffKind::Undo)
    );
    assert_eq!(reopened.project(), &s1_project);
    assert_eq!(
        fs::read(&doc_path).expect("read zonda.json after undo"),
        s1_bytes,
        "undoing restore must revert back to S1 byte-for-byte"
    );

    let redo_diff = reopened.redo().expect("redo snapshot restore");
    assert_eq!(
        (redo_diff.base_revision, redo_diff.revision, redo_diff.kind),
        (3, 4, DiffKind::Redo)
    );
    assert_eq!(reopened.project(), &s0_project);
    assert_eq!(
        fs::read(&doc_path).expect("read zonda.json after redo"),
        s0_bytes,
        "redoing restore must return to S0 byte-for-byte"
    );

    // Verify assets/ and external source media checksums and mtimes are completely untouched.
    assert_eq!(sha256_file(&asset_path).expect("asset sha"), initial_asset_sha);
    assert_eq!(
        fs::metadata(&asset_path)
            .expect("asset meta")
            .modified()
            .expect("asset mtime"),
        initial_asset_mtime
    );
    assert_eq!(
        sha256_file(&external_source).expect("source sha"),
        initial_source_sha
    );
    assert_eq!(
        fs::metadata(&external_source)
            .expect("source meta")
            .modified()
            .expect("source mtime"),
        initial_source_mtime
    );
}

#[test]
fn corrupt_missing_and_adversarial_snapshots_fail_cleanly_without_mutating_project() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _, _) = seed_project_dir(&tmp, "adversarial-snapshots", 2);
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_json_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    // Commit one baseline edit so undo_history.json exists.
    let tx = Transaction::single(
        "Baseline",
        Command::RenameDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: "Baseline Poster".to_string(),
        },
    )
    .expect("tx");
    let _ = engine
        .commit(tx, "2026-12-15T13:00:00Z")
        .expect("commit baseline");

    let snap = engine
        .create_named_snapshot("Valid checkpoint", "2026-12-15T13:01:00Z")
        .expect("create valid snapshot");

    let pre_project = engine.project().clone();
    let pre_rev = engine.revision();
    let pre_doc_bytes = fs::read(&doc_path).expect("read pre zonda.json");
    let pre_hist_bytes = fs::read(&history_json_path).expect("read pre undo_history.json");

    let assert_state_unchanged = |eng: &ProjectEngine| {
        assert_eq!(eng.project(), &pre_project);
        assert_eq!(eng.revision(), pre_rev);
        assert_eq!(
            fs::read(&doc_path).expect("read zonda.json"),
            pre_doc_bytes,
            "zonda.json must not mutate on snapshot error"
        );
        assert_eq!(
            fs::read(&history_json_path).expect("read undo_history.json"),
            pre_hist_bytes,
            "undo_history.json must not mutate on snapshot error"
        );
    };

    // 1. Missing snapshot ID returns SnapshotNotFound without mutating state.
    let missing_err = engine
        .restore_snapshot("snap-999999")
        .expect_err("missing snapshot id must fail");
    assert!(
        matches!(missing_err, EngineError::SnapshotNotFound { ref snapshot_id } if snapshot_id == "snap-999999"),
        "expected SnapshotNotFound, got: {missing_err:?}"
    );
    assert_state_unchanged(&engine);

    // 2. Traversal / empty / NUL snapshot IDs are rejected without mutating state.
    for bad_id in ["", "   ", "../snap-000001", "snap/1", "snap\0id"] {
        assert!(
            engine.restore_snapshot(bad_id).is_err(),
            "bad snapshot id `{bad_id:?}` must fail"
        );
        assert_state_unchanged(&engine);
    }

    // 3. Corrupt gzip payload inside SQLite row fails cleanly without mutating project.
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1 WHERE snapshot_id = ?2",
            rusqlite::params![b"not valid gzip bytes".as_slice(), &snap.snapshot_id],
        )
        .expect("corrupt payload");
    }
    let corrupt_err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("corrupt gzip blob must fail");
    assert!(
        matches!(corrupt_err, EngineError::CorruptSnapshot { .. }),
        "expected CorruptSnapshot for bad gzip, got: {corrupt_err:?}"
    );
    assert_state_unchanged(&engine);

    // 4. Gzip bomb exceeding ParseLimits.max_bytes is rejected safely before OOM.
    let mut bomb_encoder = GzEncoder::new(Vec::new(), Compression::best());
    let chunk = vec![b' '; 64 * 1024];
    for _ in 0..8 {
        bomb_encoder.write_all(&chunk).expect("write bomb chunk");
    }
    let bomb_bytes = bomb_encoder.finish().expect("finish bomb");
    assert!(bomb_bytes.len() < 8 * 1024, "bomb should be tiny compressed");
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots SET payload_compressed = ?1, compressed_bytes = ?2, uncompressed_bytes = ?3 WHERE snapshot_id = ?4",
            rusqlite::params![
                bomb_bytes.as_slice(),
                bomb_bytes.len() as i64,
                (512 * 1024) as i64,
                &snap.snapshot_id,
            ],
        )
        .expect("insert bomb");
    }
    let tight_limits = ParseLimits {
        max_bytes: 64 * 1024,
        max_depth: 64,
    };
    let mut tight_engine =
        ProjectEngine::open_with_limits(&canonical_dir, tight_limits).expect("open tight");
    let bomb_err = tight_engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("gzip bomb exceeding max_bytes must fail");
    assert!(
        matches!(
            bomb_err,
            EngineError::CorruptSnapshot { .. }
                | EngineError::Doc(zonda_doc::DocError::FileTooLarge { .. })
        ),
        "expected bounded error for gzip bomb, got: {bomb_err:?}"
    );
    assert_state_unchanged(&tight_engine);

    // 5. Completely corrupt history.db file returns structured error without mutating project.
    fs::write(&db_path, b"this is not a sqlite database at all").expect("overwrite db with junk");
    assert!(engine.list_snapshots().is_err());
    assert!(engine.restore_snapshot(&snap.snapshot_id).is_err());
    assert_state_unchanged(&engine);

    // 6. Symlinked history.db escaping outside project root is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside_db = tmp.path().join("outside-history.db");
        fs::write(&outside_db, b"outside").expect("write outside");
        fs::remove_file(&db_path).expect("remove db");
        symlink(&outside_db, &db_path).expect("symlink db");
        assert!(engine.list_snapshots().is_err());
        assert!(engine.create_named_snapshot("Blocked", "2026-12-15T13:10:00Z").is_err());
        assert!(engine.restore_snapshot(&snap.snapshot_id).is_err());
        assert_state_unchanged(&engine);
    }
}

#[test]
fn workspace_has_zero_git_dependencies_or_git_subprocesses_and_isolates_sqlite_to_engine() {
    let root = repo_root();

    // 1. Root Cargo.toml and Cargo.lock must contain zero Git crate dependencies.
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    for forbidden_git_crate in ["git2", "libgit2-sys", "gix", "git-repository"] {
        assert!(
            !cargo_toml.contains(forbidden_git_crate),
            "root Cargo.toml must not depend on Git crate `{forbidden_git_crate}`"
        );
    }
    if let Ok(cargo_lock) = fs::read_to_string(root.join("Cargo.lock")) {
        for forbidden_git_crate in [
            "name = \"git2\"",
            "name = \"libgit2-sys\"",
            "name = \"gix\"",
            "name = \"git-repository\"",
        ] {
            assert!(
                !cargo_lock.contains(forbidden_git_crate),
                "Cargo.lock must not pull in Git crate `{forbidden_git_crate}`"
            );
        }
    }

    // 2. Non-engine crates must not declare rusqlite in Cargo.toml.
    for crate_name in [
        "zonda-time",
        "zonda-doc",
        "zonda-proto",
        "zonda-render",
        "zonda-media",
        "zonda",
    ] {
        let manifest = fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
            .expect("read crate Cargo.toml");
        assert!(
            !manifest.contains("rusqlite"),
            "ADR-0001 violation: `{crate_name}/Cargo.toml` must not depend on rusqlite"
        );
    }

    // 3. No crate source file under crates/*/src/ may invoke a `git` subprocess.
    fn collect_src_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    collect_src_rs(&p, out);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    let mut src_files = Vec::new();
    for entry in fs::read_dir(root.join("crates")).expect("read crates/") {
        let src_dir = entry.expect("dir entry").path().join("src");
        if src_dir.is_dir() {
            collect_src_rs(&src_dir, &mut src_files);
        }
    }
    assert!(!src_files.is_empty());
    for file in src_files {
        let content = fs::read_to_string(&file).expect("read src file");
        assert!(
            !content.contains("Command::new(\"git\")"),
            "forbidden git subprocess invocation in {}",
            file.display()
        );
    }
}
