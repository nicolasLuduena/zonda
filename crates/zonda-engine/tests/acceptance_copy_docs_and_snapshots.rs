use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME, Deliverable, DocError,
    ExportFormat, INTERNALS_DIR_NAME, Layer, LayerKind, PROJECT_FILE_NAME, Page, Project,
    Transform2D, import_image_copy, init_project_in_dir, save_project_dir, sha256_bytes,
};
use zonda_engine::{EngineError, HISTORY_DB_FILE_NAME, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_proto::{Command, DiffKind, DiffOp, ProtoError, Transaction};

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

fn seed_project_dir(tmp: &TempDir, name: &str, layer_count: usize) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A5 Copy Doc Engine", "2026-12-15T15:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &fixture_quad_path(), "media-quad", None)
        .expect("import fixture quad");
    project.media.insert(media.id.clone(), media);

    let mut layers = Vec::with_capacity(layer_count);
    for idx in 0..layer_count {
        layers.push(make_layer(
            &format!("layer-{idx:03}"),
            &format!("Layer {idx:03} — Creative Element"),
            32.0 + (idx as f32) * 7.5,
            24.0 + (idx as f32) * 3.25,
            ((idx * 17) % 360) as f32,
        ));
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
                    background: ColorRgba::from_u8(18, 22, 34, 255),
                    layers,
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main Poster".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 1920,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

#[test]
fn create_and_update_copy_doc_commands_write_utf8_markdown_with_atomic_undo_redo_across_restarts() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "copy-doc-undo-redo", 2);
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let en_disk = canonical_dir.join(DOCS_DIR_NAME).join("script-en.md");
    let es_disk = canonical_dir
        .join(DOCS_DIR_NAME)
        .join("es")
        .join("caption.md");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let rev0_zonda = fs::read(&doc_path).expect("read rev0 zonda.json");

    let en_v1 = "# Launch Script\n\nWelcome to Zonda Studio.\n";
    let es_v1 = "# Título en Español\n\n¡Creatividad sin límites! áéíóúñ ÁÉÍÓÚÑ ¿¡\n";

    // Tx1: Create two attached Copy Docs (English + Spanish) AND rename deliverable atomically.
    let tx1 = Transaction::new(
        "Attach multilingual Copy Docs",
        vec![
            Command::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster + Copy".to_string(),
            },
            Command::CreateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc: CopyDoc {
                    id: "copy-en".to_string(),
                    title: "Launch Script".to_string(),
                    path: "docs/script-en.md".to_string(),
                    language: Some("en".to_string()),
                },
                content: en_v1.to_string(),
            },
            Command::CreateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc: CopyDoc {
                    id: "copy-es".to_string(),
                    title: "Caption ES".to_string(),
                    path: "docs/es/caption.md".to_string(),
                    language: Some("es-419".to_string()),
                },
                content: es_v1.to_string(),
            },
        ],
    )
    .expect("tx1");

    let d1 = engine
        .commit(tx1, "2026-12-15T15:01:00Z")
        .expect("commit tx1");
    assert_eq!((d1.base_revision, d1.revision, d1.kind), (0, 1, DiffKind::Commit));
    assert_eq!(d1.ops.len(), 3);
    assert!(matches!(d1.ops[1], DiffOp::CopyDocCreated { .. }));
    assert!(matches!(d1.ops[2], DiffOp::CopyDocCreated { .. }));

    assert_eq!(fs::read_to_string(&en_disk).expect("read en_v1"), en_v1);
    assert_eq!(fs::read_to_string(&es_disk).expect("read es_v1"), es_v1);
    assert_eq!(engine.copy_doc_content("docs/script-en.md"), Some(en_v1));
    assert_eq!(engine.copy_doc_content("docs/es/caption.md"), Some(es_v1));
    assert_eq!(
        engine
            .project()
            .deliverables
            .get("deliv-main")
            .expect("deliverable")
            .copy_docs
            .len(),
        2
    );
    let rev1_zonda = fs::read(&doc_path).expect("read rev1 zonda.json");

    // Tx2: Update Spanish Copy Doc content alongside a zonda.json edit.
    let es_v2 = "# Título Actualizado\n\n¿Listos para crear? ¡Sí! ñandú, pingüino, acción.\n";
    let tx2 = Transaction::new(
        "Update Spanish copy and deliverable name",
        vec![
            Command::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Poster V2".to_string(),
            },
            Command::UpdateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc_id: "copy-es".to_string(),
                content: es_v2.to_string(),
            },
        ],
    )
    .expect("tx2");

    let d2 = engine
        .commit(tx2, "2026-12-15T15:02:00Z")
        .expect("commit tx2");
    assert_eq!((d2.base_revision, d2.revision, d2.kind), (1, 2, DiffKind::Commit));
    assert!(matches!(d2.ops[1], DiffOp::CopyDocUpdated { .. }));
    assert_eq!(fs::read_to_string(&es_disk).expect("read es_v2"), es_v2);
    let rev2_zonda = fs::read(&doc_path).expect("read rev2 zonda.json");

    // Simulate full process restart before Undo/Redo.
    drop(engine);
    let mut reopened = ProjectEngine::open(&canonical_dir).expect("reopen after commits");
    assert_eq!(reopened.revision(), 2);
    assert_eq!(reopened.copy_doc_content("docs/script-en.md"), Some(en_v1));
    assert_eq!(reopened.copy_doc_content("docs/es/caption.md"), Some(es_v2));

    // Undo Tx2: reverts es_v2 -> es_v1 AND zonda.json -> rev1_zonda.
    let u1 = reopened.undo().expect("undo tx2");
    assert_eq!((u1.base_revision, u1.revision, u1.kind), (2, 3, DiffKind::Undo));
    assert_eq!(fs::read_to_string(&es_disk).expect("read reverted es_v1"), es_v1);
    assert_eq!(fs::read(&doc_path).expect("read rev1 zonda"), rev1_zonda);
    assert_eq!(reopened.copy_doc_content("docs/es/caption.md"), Some(es_v1));

    // Undo Tx1: removes both docs/*.md files AND reverts zonda.json -> rev0_zonda.
    let u2 = reopened.undo().expect("undo tx1");
    assert_eq!((u2.base_revision, u2.revision, u2.kind), (3, 4, DiffKind::Undo));
    assert!(!en_disk.exists(), "undoing CreateCopyDoc must remove docs/script-en.md");
    assert!(!es_disk.exists(), "undoing CreateCopyDoc must remove docs/es/caption.md");
    assert_eq!(fs::read(&doc_path).expect("read rev0 zonda"), rev0_zonda);
    assert!(reopened.copy_docs().is_empty());

    // Redo Tx1 and Tx2 across another restart.
    drop(reopened);
    let mut reopened2 = ProjectEngine::open(&canonical_dir).expect("reopen after undo");
    let r1 = reopened2.redo().expect("redo tx1");
    assert_eq!((r1.base_revision, r1.revision, r1.kind), (4, 5, DiffKind::Redo));
    assert_eq!(fs::read_to_string(&en_disk).expect("read redone en_v1"), en_v1);
    assert_eq!(fs::read_to_string(&es_disk).expect("read redone es_v1"), es_v1);
    assert_eq!(fs::read(&doc_path).expect("read redone rev1 zonda"), rev1_zonda);

    let r2 = reopened2.redo().expect("redo tx2");
    assert_eq!((r2.base_revision, r2.revision, r2.kind), (5, 6, DiffKind::Redo));
    assert_eq!(fs::read_to_string(&es_disk).expect("read redone es_v2"), es_v2);
    assert_eq!(fs::read(&doc_path).expect("read redone rev2 zonda"), rev2_zonda);
}

#[test]
fn time_travel_snapshots_capture_and_restore_zonda_json_and_copy_docs_within_64kb_budget() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "snapshot-50-layers-10kb-md", 50);
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);
    let main_md_disk = canonical_dir.join(DOCS_DIR_NAME).join("campaign-brief.md");
    let extra_md_disk = canonical_dir.join(DOCS_DIR_NAME).join("es").join("extra.md");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");

    // Build a realistic >10 KB multilingual UTF-8 Markdown document (en + es with accents/¿¡/ñ).
    let mut ten_kb_md = String::from("# Studio Production Notes — Edición 2026\n\n");
    let paragraph = concat!(
        "## Scene Overview & Voiceover (EN / ES)\n",
        "- English narration: Crisp typography, exact timing, and deterministic rendering.\n",
        "- Narración en español: ¡Diseño creativo con precisión matemática! áéíóúñ ÁÉÍÓÚÑ ¿¡\n",
        "- Notes: Keep layout clean, contrast high, and copy concise across slides.\n\n",
    );
    while ten_kb_md.len() < 10 * 1024 + 256 {
        let section_num = ten_kb_md.len() / 256;
        ten_kb_md.push_str(&format!("### Section {section_num}\n"));
        ten_kb_md.push_str(paragraph);
    }
    assert!(
        ten_kb_md.len() >= 10 * 1024,
        "fixture Markdown must be at least 10 KB, got {} bytes",
        ten_kb_md.len()
    );

    // Attach 10 KB Copy Doc to the 50-layer project.
    let tx_attach = Transaction::single(
        "Attach 10 KB Copy Doc",
        Command::CreateCopyDoc {
            deliverable_id: "deliv-main".to_string(),
            copy_doc: CopyDoc {
                id: "copy-brief".to_string(),
                title: "Production Notes".to_string(),
                path: "docs/campaign-brief.md".to_string(),
                language: Some("es".to_string()),
            },
            content: ten_kb_md.clone(),
        },
    )
    .expect("tx_attach");
    let _ = engine
        .commit(tx_attach, "2026-12-15T16:00:00Z")
        .expect("commit attach");

    let cp_project = engine.project().clone();
    let cp_zonda_bytes = fs::read(&doc_path).expect("read checkpoint zonda.json");

    // Create Time Travel Snapshot at checkpoint with 50 layers + 10 KB Markdown.
    let snap = engine
        .create_named_snapshot("50 layers + 10 KB copy", "2026-12-15T16:01:00Z")
        .expect("create snapshot");

    const MAX_COMPRESSED_BYTES: u64 = 64 * 1024;
    assert!(
        snap.compressed_bytes <= MAX_COMPRESSED_BYTES,
        "50-layer + 10 KB Markdown snapshot compressed_bytes={} exceeded 64 KB ({MAX_COMPRESSED_BYTES})",
        snap.compressed_bytes
    );
    assert!(
        snap.compressed_bytes < snap.uncompressed_bytes,
        "snapshot must compress ({} vs {})",
        snap.compressed_bytes,
        snap.uncompressed_bytes
    );

    // Inspect SQLite row directly to verify stored BLOB <= 64 KB.
    {
        let conn = Connection::open(&db_path).expect("open history.db");
        let stored_len: i64 = conn
            .query_row(
                "SELECT LENGTH(payload_compressed) FROM snapshots WHERE snapshot_id = ?1",
                [&snap.snapshot_id],
                |row| row.get(0),
            )
            .expect("query compressed length");
        assert_eq!(stored_len as u64, snap.compressed_bytes);
        assert!((stored_len as u64) <= MAX_COMPRESSED_BYTES);
    }

    // Mutate BOTH zonda.json AND Copy Docs (edit existing + attach a brand-new extra doc).
    let mutated_md = "# Overwritten Draft\n\nCompletely different text after checkpoint.\n";
    let extra_md = "# Extra Post-Checkpoint Note\n\n¡Nuevo archivo posterior al checkpoint!\n";
    let tx_mutate = Transaction::new(
        "Mutate layout and copy after checkpoint",
        vec![
            Command::RenameDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: "Mutated Deliverable".to_string(),
            },
            Command::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: make_layer("layer-extra", "Extra Layer", 10.0, 20.0, 5.0),
                index: None,
            },
            Command::UpdateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc_id: "copy-brief".to_string(),
                content: mutated_md.to_string(),
            },
            Command::CreateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc: CopyDoc {
                    id: "copy-extra".to_string(),
                    title: "Extra ES Note".to_string(),
                    path: "docs/es/extra.md".to_string(),
                    language: Some("es".to_string()),
                },
                content: extra_md.to_string(),
            },
        ],
    )
    .expect("tx_mutate");
    let _ = engine
        .commit(tx_mutate, "2026-12-15T16:05:00Z")
        .expect("commit mutate");

    let mutated_zonda_bytes = fs::read(&doc_path).expect("read mutated zonda.json");
    assert_eq!(fs::read_to_string(&main_md_disk).expect("mutated md"), mutated_md);
    assert_eq!(fs::read_to_string(&extra_md_disk).expect("extra md"), extra_md);

    // Simulate process restart, then restore checkpoint.
    drop(engine);
    let mut restarted = ProjectEngine::open(&canonical_dir).expect("reopen engine");
    let restore_diff = restarted
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore snapshot");
    assert_eq!(restore_diff.kind, DiffKind::Commit);
    assert_eq!(restarted.project(), &cp_project);
    assert_eq!(
        fs::read(&doc_path).expect("restored zonda.json"),
        cp_zonda_bytes,
        "zonda.json must match exact checkpoint bytes"
    );
    assert_eq!(
        fs::read_to_string(&main_md_disk).expect("restored campaign-brief.md"),
        ten_kb_md,
        "attached Copy Doc must be restored to exact checkpoint UTF-8 content"
    );
    assert!(
        !extra_md_disk.exists(),
        "Copy Doc created after checkpoint must be removed on snapshot restore"
    );

    // Restart again, verify state persists, then Undo and Redo the snapshot restore!
    drop(restarted);
    let mut after_restore = ProjectEngine::open(&canonical_dir).expect("reopen after restore");
    assert_eq!(after_restore.project(), &cp_project);
    assert_eq!(
        after_restore.copy_doc_content("docs/campaign-brief.md"),
        Some(ten_kb_md.as_str())
    );
    assert!(after_restore.copy_doc_content("docs/es/extra.md").is_none());

    let _ = after_restore.undo().expect("undo snapshot restore");
    assert_eq!(fs::read(&doc_path).expect("zonda after undo"), mutated_zonda_bytes);
    assert_eq!(fs::read_to_string(&main_md_disk).expect("md after undo"), mutated_md);
    assert_eq!(fs::read_to_string(&extra_md_disk).expect("extra after undo"), extra_md);

    let _ = after_restore.redo().expect("redo snapshot restore");
    assert_eq!(fs::read(&doc_path).expect("zonda after redo"), cp_zonda_bytes);
    assert_eq!(fs::read_to_string(&main_md_disk).expect("md after redo"), ten_kb_md);
    assert!(!extra_md_disk.exists());
}

#[test]
fn adversarial_copy_doc_traversal_and_failed_tx_rollback_prevent_any_fs_mutation() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_dir(&tmp, "adversarial-tx", 1);
    let doc_path = canonical_dir.join(PROJECT_FILE_NAME);
    let history_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(UNDO_HISTORY_FILE_NAME);
    let outside_secret = tmp.path().join("outside-secret.md");
    fs::write(&outside_secret, "DO NOT TOUCH").expect("write outside secret");

    let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
    let initial_zonda = fs::read(&doc_path).expect("read initial zonda.json");

    // 1. Traversal and absolute Copy Doc paths are rejected at protocol validation before any FS I/O.
    for bad_path in [
        "../outside-secret.md",
        "docs/../outside-secret.md",
        "/etc/passwd",
        "/tmp/pwned.md",
        "assets/bad.md",
        "docs\\bad.md",
        "docs/bad.txt",
    ] {
        let tx_res = Transaction::single(
            "Malicious CopyDoc",
            Command::CreateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc: CopyDoc {
                    id: "bad-doc".to_string(),
                    title: "Bad".to_string(),
                    path: bad_path.to_string(),
                    language: None,
                },
                content: "pwned".to_string(),
            },
        );
        assert!(
            matches!(
                tx_res,
                Err(ProtoError::Doc(
                    DocError::PathTraversal { .. } | DocError::InvalidField { .. }
                ))
            ),
            "bad copy doc path `{bad_path}` must fail validation with structured error, got: {tx_res:?}"
        );
    }

    // Even if someone bypasses Transaction::single and constructs the struct directly,
    // ProjectEngine::commit must still reject it before touching disk.
    let raw_bad_tx = Transaction {
        label: "Bypassed traversal".to_string(),
        commands: vec![Command::CreateCopyDoc {
            deliverable_id: "deliv-main".to_string(),
            copy_doc: CopyDoc {
                id: "bad-raw".to_string(),
                title: "Bad Raw".to_string(),
                path: "../outside-secret.md".to_string(),
                language: None,
            },
            content: "overwritten".to_string(),
        }],
    };
    let err = engine
        .commit(raw_bad_tx, "2026-12-15T17:00:00Z")
        .expect_err("raw traversal tx must fail");
    assert!(matches!(
        err,
        EngineError::Proto(ProtoError::Doc(DocError::PathTraversal { .. }))
            | EngineError::Doc(DocError::PathTraversal { .. })
    ));

    // 2. Atomic multi-command rollback: valid CreateCopyDoc followed by failing UpdateCopyDoc
    // must NOT create any file in <project>/docs/ or mutate zonda.json.
    let failing_multi_tx = Transaction::new(
        "Partial failure rollback",
        vec![
            Command::CreateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc: CopyDoc {
                    id: "doc-good".to_string(),
                    title: "Good Doc".to_string(),
                    path: "docs/should-not-exist.md".to_string(),
                    language: Some("en".to_string()),
                },
                content: "# Should never hit disk\n".to_string(),
            },
            Command::UpdateCopyDoc {
                deliverable_id: "deliv-main".to_string(),
                copy_doc_id: "nonexistent-copy-doc".to_string(),
                content: "boom".to_string(),
            },
        ],
    )
    .expect("statically valid multi-command tx");
    let multi_err = engine
        .commit(failing_multi_tx, "2026-12-15T17:01:00Z")
        .expect_err("second command fails");
    assert!(matches!(
        multi_err,
        EngineError::NotFound {
            kind: "copy_doc",
            ..
        }
    ));

    assert_eq!(engine.revision(), 0);
    assert!(!canonical_dir.join(DOCS_DIR_NAME).exists());
    assert!(!history_path.exists());
    assert_eq!(fs::read(&doc_path).expect("zonda unchanged"), initial_zonda);
    assert_eq!(
        fs::read_to_string(&outside_secret).expect("outside secret unchanged"),
        "DO NOT TOUCH"
    );

    // 3. Tampered .zonda/history.db snapshot containing a traversal Copy Doc path must be rejected
    // cleanly before any filesystem write!
    let snap = engine
        .create_named_snapshot("Baseline", "2026-12-15T17:02:00Z")
        .expect("create baseline snapshot");
    let db_path = canonical_dir
        .join(INTERNALS_DIR_NAME)
        .join(HISTORY_DB_FILE_NAME);

    let mut evil_copy_docs = BTreeMap::new();
    evil_copy_docs.insert("../outside-secret.md".to_string(), "TAMPERED".to_string());
    let evil_bundle = serde_json::json!({
        "bundle_version": 1,
        "project": engine.project(),
        "copy_docs": evil_copy_docs,
    });
    let evil_raw = serde_json::to_vec(&evil_bundle).expect("serialize evil bundle");
    let evil_sha = sha256_bytes(&evil_raw);
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&evil_raw).expect("compress evil");
    let evil_compressed = encoder.finish().expect("finish gzip");

    {
        let conn = Connection::open(&db_path).expect("open history.db");
        conn.execute(
            "UPDATE snapshots
             SET payload_compressed = ?1,
                 compressed_bytes = ?2,
                 uncompressed_bytes = ?3,
                 payload_sha256 = ?4
             WHERE snapshot_id = ?5",
            rusqlite::params![
                evil_compressed.as_slice(),
                evil_compressed.len() as i64,
                evil_raw.len() as i64,
                evil_sha,
                &snap.snapshot_id,
            ],
        )
        .expect("tamper snapshot row");
    }

    let restore_err = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect_err("tampered snapshot with traversal path must be rejected");
    assert!(matches!(
        restore_err,
        EngineError::Doc(DocError::PathTraversal { .. }) | EngineError::CorruptSnapshot { .. }
    ));
    assert_eq!(
        fs::read_to_string(&outside_secret).expect("outside secret still untouched"),
        "DO NOT TOUCH"
    );
}
