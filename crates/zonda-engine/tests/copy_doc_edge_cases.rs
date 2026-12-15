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
