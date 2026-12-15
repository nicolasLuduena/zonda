use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME, Deliverable, DocError,
    ExportFormat, INTERNALS_DIR_NAME, PROJECT_FILE_NAME, Page, Project, init_project_in_dir,
    save_project_dir, sha256_bytes,
};
use zonda_engine::{CommandBus, EngineError, HISTORY_DB_FILE_NAME, ProjectEngine};
use zonda_proto::{Command, Transaction};

fn seed_two_deliverable_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(&tmp.path().join(name), "Copy Edge Studio", "2026-12-15T19:00:00Z")
            .expect("init");
    project.compositions.insert(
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
    project.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "Deliverable 1".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "d2".to_string(),
        Deliverable {
            id: "d2".to_string(),
            name: "Deliverable 2".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");
    (canonical_dir, project)
}

#[test]
fn create_deliverable_with_preattached_copy_docs_and_cross_deliverable_path_collisions_fail() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, project) = seed_two_deliverable_project(&tmp, "collisions");
    let mut bus = CommandBus::new(project).expect("bus");

    // 1. CreateDeliverable cannot pre-attach copy_docs without file content.
    let bad_deliv_tx = Transaction::single(
        "Preattached copy doc",
        Command::CreateDeliverable {
            deliverable: Deliverable {
                id: "d3".to_string(),
                name: "D3".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: vec![CopyDoc {
                    id: "cd1".to_string(),
                    title: "Title".to_string(),
                    path: "docs/orphan.md".to_string(),
                    language: None,
                }],
            },
        },
    )
    .expect("tx");
    assert!(bus.commit(bad_deliv_tx, "2026-12-15T19:01:00Z").is_err());

    // 2. Empty Markdown content is allowed and roundtrips cleanly.
    let empty_tx = Transaction::single(
        "Create empty doc",
        Command::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "doc-empty".to_string(),
                title: "Blank".to_string(),
                path: "docs/blank.md".to_string(),
                language: None,
            },
            content: String::new(),
        },
    )
    .expect("tx");
    let _ = bus.commit(empty_tx, "2026-12-15T19:02:00Z").expect("commit");
    assert_eq!(bus.copy_doc_content("docs/blank.md"), Some(""));

    // 3. Same path on a different Deliverable must fail with DuplicateId.
    let dup_path_tx = Transaction::single(
        "Duplicate path on d2",
        Command::CreateCopyDoc {
            deliverable_id: "d2".to_string(),
            copy_doc: CopyDoc {
                id: "doc-other".to_string(),
                title: "Other".to_string(),
                path: "docs/blank.md".to_string(),
                language: Some("en".to_string()),
            },
            content: "collide".to_string(),
        },
    )
    .expect("tx");
    let err = bus
        .commit(dup_path_tx, "2026-12-15T19:03:00Z")
        .expect_err("duplicate path across deliverables must fail");
    assert!(matches!(
        err,
        EngineError::DuplicateId {
            kind: "copy_doc_path",
            ..
        }
    ));
}

#[test]
fn legacy_a4_raw_project_snapshot_row_restores_cleanly_and_removes_newer_copy_docs() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, initial_project) = seed_two_deliverable_project(&tmp, "legacy-a4");
    let mut engine = ProjectEngine::open(&canonical_dir).expect("open");

    // Create a normal snapshot to initialize .zonda/history.db schema, then replace its payload
    // with a legacy A4 raw Project JSON blob (without SnapshotBundle wrapper).
    let snap = engine
        .create_named_snapshot("Legacy A4 row", "2026-12-15T19:10:00Z")
        .expect("create snap");
    let raw_project_json = initial_project.to_json_pretty().expect("json");
    let raw_bytes = raw_project_json.as_bytes();
    let raw_sha = sha256_bytes(raw_bytes);
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(raw_bytes).expect("compress");
    let compressed = enc.finish().expect("finish");

    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute(
            "UPDATE snapshots
             SET payload_compressed = ?1,
                 compressed_bytes = ?2,
                 uncompressed_bytes = ?3,
                 payload_sha256 = ?4
             WHERE snapshot_id = ?5",
            rusqlite::params![
                compressed.as_slice(),
                compressed.len() as i64,
                raw_bytes.len() as i64,
                raw_sha,
                &snap.snapshot_id,
            ],
        )
        .expect("write legacy payload");
    }

    // Attach a Copy Doc after the legacy snapshot.
    let tx = Transaction::single(
        "Attach post-legacy doc",
        Command::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "doc-1".to_string(),
                title: "Post Legacy".to_string(),
                path: "docs/post-legacy.md".to_string(),
                language: Some("en".to_string()),
            },
            content: "# After A4\n".to_string(),
        },
    )
    .expect("tx");
    let _ = engine.commit(tx, "2026-12-15T19:11:00Z").expect("commit");
    let doc_disk = canonical_dir.join(DOCS_DIR_NAME).join("post-legacy.md");
    assert!(doc_disk.is_file());

    // Restoring the legacy A4 snapshot restores zonda.json AND removes post-legacy.md!
    let _ = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore legacy a4 snapshot");
    assert_eq!(engine.project(), &initial_project);
    assert!(!doc_disk.exists());
    assert!(engine.copy_docs().is_empty());

    // Undo brings post-legacy.md back!
    let _ = engine.undo().expect("undo legacy restore");
    assert_eq!(fs::read_to_string(&doc_disk).expect("read restored"), "# After A4\n");
}

#[cfg(unix)]
#[test]
fn post_open_symlink_planted_at_docs_dir_fails_before_mutating_zonda_json() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_two_deliverable_project(&tmp, "post-open-symlink");
    let outside_dir = tmp.path().join("outside-target");
    fs::create_dir_all(&outside_dir).expect("create outside dir");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open");
    let pre_zonda = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read pre zonda");

    // Plant a symlink at <project>/docs after opening the engine.
    symlink(&outside_dir, canonical_dir.join(DOCS_DIR_NAME)).expect("plant docs symlink");

    let tx = Transaction::single(
        "Attempt write through planted symlink",
        Command::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "doc-1".to_string(),
                title: "Blocked".to_string(),
                path: "docs/blocked.md".to_string(),
                language: None,
            },
            content: "should not write".to_string(),
        },
    )
    .expect("tx");
    let err = engine
        .commit(tx, "2026-12-15T19:20:00Z")
        .expect_err("symlinked docs dir must fail commit");
    assert!(matches!(err, EngineError::Doc(DocError::PathTraversal { .. })));
    assert_eq!(engine.revision(), 0);
    assert_eq!(
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read post zonda"),
        pre_zonda
    );
    assert!(!outside_dir.join("blocked.md").exists());

    let _ = BTreeMap::<String, String>::new();
}

#[test]
fn unattached_file_on_disk_is_never_overwritten_or_deleted_by_create_copy_doc_undo_or_restore() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_two_deliverable_project(&tmp, "unattached-collision");
    let docs_dir = canonical_dir.join(DOCS_DIR_NAME);
    fs::create_dir_all(&docs_dir).expect("create docs dir");

    let existing_path = docs_dir.join("x.md");
    let original_bytes = b"# Hand-written Notes\n\n\xc2\xa1No borrar! Original copy.\n";
    fs::write(&existing_path, original_bytes).expect("write unattached docs/x.md");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let pre_zonda = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read pre zonda");

    // 1. Direct CreateCopyDoc targeting an unattached file on disk must be rejected.
    let create_tx = Transaction::single(
        "Create colliding copy doc",
        Command::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "doc-x".to_string(),
                title: "Colliding".to_string(),
                path: "docs/x.md".to_string(),
                language: Some("es".to_string()),
            },
            content: String::new(),
        },
    )
    .expect("tx");
    let err = engine
        .commit(create_tx, "2026-12-15T20:00:00Z")
        .expect_err("CreateCopyDoc must reject unattached file already on disk");
    assert!(
        matches!(
            err,
            EngineError::DuplicateId {
                kind: "copy_doc_path",
                ref id
            } if id == "docs/x.md"
        ),
        "expected DuplicateId(copy_doc_path, docs/x.md), got: {err:?}"
    );
    assert_eq!(engine.revision(), 0);
    assert!(matches!(engine.undo(), Err(EngineError::NothingToUndo)));
    assert_eq!(
        fs::read(&existing_path).expect("read original docs/x.md"),
        original_bytes,
        "original unattached file bytes must survive untouched"
    );
    assert_eq!(
        fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("read post zonda"),
        pre_zonda
    );

    // 2. Multi-command tx creating docs/fresh.md + colliding docs/x.md must reject atomically
    // before writing docs/fresh.md.
    let multi_tx = Transaction::new(
        "Fresh plus colliding",
        vec![
            Command::CreateCopyDoc {
                deliverable_id: "d1".to_string(),
                copy_doc: CopyDoc {
                    id: "doc-fresh".to_string(),
                    title: "Fresh".to_string(),
                    path: "docs/fresh.md".to_string(),
                    language: None,
                },
                content: "# Should not be written\n".to_string(),
            },
            Command::CreateCopyDoc {
                deliverable_id: "d1".to_string(),
                copy_doc: CopyDoc {
                    id: "doc-x2".to_string(),
                    title: "Colliding 2".to_string(),
                    path: "docs/x.md".to_string(),
                    language: None,
                },
                content: "overwrite".to_string(),
            },
        ],
    )
    .expect("multi_tx");
    assert!(matches!(
        engine.commit(multi_tx, "2026-12-15T20:01:00Z"),
        Err(EngineError::DuplicateId {
            kind: "copy_doc_path",
            ..
        })
    ));
    assert!(!docs_dir.join("fresh.md").exists());
    assert_eq!(
        fs::read(&existing_path).expect("read original docs/x.md"),
        original_bytes
    );

    // 3. RestoreDocument from a snapshot must also refuse to overwrite an unattached file
    // created at a captured path after that Copy Doc was undone.
    let snap_doc_tx = Transaction::single(
        "Attach snap doc",
        Command::CreateCopyDoc {
            deliverable_id: "d1".to_string(),
            copy_doc: CopyDoc {
                id: "doc-snap".to_string(),
                title: "Snap Doc".to_string(),
                path: "docs/snap.md".to_string(),
                language: Some("en".to_string()),
            },
            content: "# Snapshot Content\n".to_string(),
        },
    )
    .expect("snap_doc_tx");
    let _ = engine
        .commit(snap_doc_tx, "2026-12-15T20:02:00Z")
        .expect("commit snap doc");
    let snap = engine
        .create_named_snapshot("With snap.md", "2026-12-15T20:03:00Z")
        .expect("create snapshot");

    // Undo detaches and removes docs/snap.md; then user writes an unattached file there by hand.
    let _ = engine.undo().expect("undo attach");
    let snap_disk = docs_dir.join("snap.md");
    assert!(!snap_disk.exists());
    let manual_bytes = b"# Manual Draft\n\nDo not clobber on restore.\n";
    fs::write(&snap_disk, manual_bytes).expect("write manual docs/snap.md");

    let restore_err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("restore_snapshot must reject unattached file at captured path");
    assert!(matches!(
        restore_err,
        EngineError::DuplicateId {
            kind: "copy_doc_path",
            ref id
        } if id == "docs/snap.md"
    ));
    assert_eq!(
        fs::read(&snap_disk).expect("manual docs/snap.md survives"),
        manual_bytes
    );

    // Redo of the undone CreateCopyDoc must likewise reject without overwriting manual_bytes.
    let redo_err = engine
        .redo()
        .expect_err("redo must reject unattached file at target path");
    assert!(matches!(
        redo_err,
        EngineError::DuplicateId {
            kind: "copy_doc_path",
            ref id
        } if id == "docs/snap.md"
    ));
    assert_eq!(
        fs::read(&snap_disk).expect("manual docs/snap.md still survives"),
        manual_bytes
    );
}
