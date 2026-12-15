use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME, Deliverable, DocError,
    ExportFormat, MAX_COPY_DOC_BYTES, MAX_COPY_DOCS_PER_DELIVERABLE, Page, Project,
    init_project_in_dir, load_project_dir, read_copy_doc, remove_copy_doc_file,
    resolve_copy_doc_path, save_project_dir, validate_copy_doc_content, validate_copy_doc_rel_path,
    write_copy_doc_atomic,
};

fn seed_project_with_composition(dir: &Path) -> (std::path::PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "A5 Copy Doc Studio", "2026-12-15T15:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(20, 24, 36, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    (canonical_dir, project)
}

#[test]
fn deliverable_models_attached_copy_docs_with_deterministic_zonda_json_and_utf8_io() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = seed_project_with_composition(&tmp.path().join("copy-proj"));

    let doc_en = CopyDoc {
        id: "copy-en".to_string(),
        title: "English Script".to_string(),
        path: format!("{DOCS_DIR_NAME}/script-en.md"),
        language: Some("en".to_string()),
    };
    let doc_es = CopyDoc {
        id: "copy-es".to_string(),
        title: "Guion en Español".to_string(),
        path: format!("{DOCS_DIR_NAME}/es/caption.md"),
        language: Some("es-419".to_string()),
    };

    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main Deliverable".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: vec![doc_en.clone(), doc_es.clone()],
        },
    );

    let saved_json_path = save_project_dir(&canonical_dir, &project).expect("save zonda.json");
    let first_bytes = fs::read(&saved_json_path).expect("read saved zonda.json");

    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);

    let _ = save_project_dir(&canonical_dir, &reloaded).expect("resave zonda.json");
    let second_bytes = fs::read(&saved_json_path).expect("reread saved zonda.json");
    assert_eq!(
        first_bytes, second_bytes,
        "saving an unmodified project with attached Copy Docs must be byte-identical"
    );

    // Multilingual UTF-8 atomic write, read, and removal strictly inside <project>/docs/.
    let es_markdown = "# Lanzamiento\n\n¡Diseño sin fricción! áéíóúñ ÁÉÍÓÚÑ ¿¡ — 100%\n";
    let written_path = write_copy_doc_atomic(&canonical_dir, &doc_es.path, es_markdown)
        .expect("write spanish copy doc");
    assert!(written_path.starts_with(canonical_dir.join(DOCS_DIR_NAME)));
    assert_eq!(
        read_copy_doc(&canonical_dir, &doc_es.path).expect("read spanish copy doc"),
        es_markdown
    );

    remove_copy_doc_file(&canonical_dir, &doc_es.path).expect("remove copy doc");
    assert!(!written_path.exists());
}

#[test]
fn deliverable_without_copy_docs_omits_field_and_deserializes_legacy_json() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = seed_project_with_composition(&tmp.path().join("legacy"));

    project.deliverables.insert(
        "deliv-legacy".to_string(),
        Deliverable {
            id: "deliv-legacy".to_string(),
            name: "Legacy Deliverable".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 512,
            height: 512,
            copy_docs: Vec::new(),
        },
    );

    let json = project.to_json_pretty().expect("serialize project");
    assert!(
        !json.contains("\"copy_docs\""),
        "empty copy_docs must be omitted to keep existing zonda.json byte-identical"
    );

    let parsed = Project::from_json_str(&json).expect("deserialize legacy json without copy_docs");
    assert_eq!(parsed, project);

    // ADR-0001 firewall: unknown marketing fields inside CopyDoc must be rejected by deny_unknown_fields.
    let raw_with_marketing = r#"{
        "id": "copy-1",
        "title": "Caption",
        "path": "docs/caption.md",
        "platform": "instagram",
        "character_limit": 2200
    }"#;
    assert!(
        serde_json::from_str::<CopyDoc>(raw_with_marketing).is_err(),
        "marketing-specific fields must never be accepted on core CopyDoc"
    );

    let _ = canonical_dir;
}

#[test]
fn copy_doc_validation_rejects_duplicates_invalid_language_and_oversized_content() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) = seed_project_with_composition(&tmp.path().join("validation"));

    // Duplicate CopyDoc ID within a Deliverable.
    project.deliverables.insert(
        "deliv-a".to_string(),
        Deliverable {
            id: "deliv-a".to_string(),
            name: "A".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 256,
            copy_docs: vec![
                CopyDoc {
                    id: "dup-id".to_string(),
                    title: "One".to_string(),
                    path: "docs/one.md".to_string(),
                    language: None,
                },
                CopyDoc {
                    id: "dup-id".to_string(),
                    title: "Two".to_string(),
                    path: "docs/two.md".to_string(),
                    language: None,
                },
            ],
        },
    );
    assert!(
        project.validate().is_err(),
        "duplicate CopyDoc id in deliverable must be rejected"
    );

    // Duplicate CopyDoc path across two different Deliverables.
    project.deliverables.clear();
    project.deliverables.insert(
        "deliv-a".to_string(),
        Deliverable {
            id: "deliv-a".to_string(),
            name: "A".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 256,
            copy_docs: vec![CopyDoc {
                id: "doc-a".to_string(),
                title: "A".to_string(),
                path: "docs/shared.md".to_string(),
                language: Some("en".to_string()),
            }],
        },
    );
    project.deliverables.insert(
        "deliv-b".to_string(),
        Deliverable {
            id: "deliv-b".to_string(),
            name: "B".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 256,
            copy_docs: vec![CopyDoc {
                id: "doc-b".to_string(),
                title: "B".to_string(),
                path: "docs/shared.md".to_string(),
                language: Some("es".to_string()),
            }],
        },
    );
    assert!(
        project.validate().is_err(),
        "duplicate CopyDoc path across deliverables must be rejected"
    );

    // Exceeding MAX_COPY_DOCS_PER_DELIVERABLE.
    let mut too_many = Vec::with_capacity(MAX_COPY_DOCS_PER_DELIVERABLE + 1);
    for idx in 0..=MAX_COPY_DOCS_PER_DELIVERABLE {
        too_many.push(CopyDoc {
            id: format!("doc-{idx}"),
            title: format!("Doc {idx}"),
            path: format!("docs/doc-{idx}.md"),
            language: None,
        });
    }
    project.deliverables.clear();
    project.deliverables.insert(
        "deliv-many".to_string(),
        Deliverable {
            id: "deliv-many".to_string(),
            name: "Many".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 256,
            copy_docs: too_many,
        },
    );
    assert!(project.validate().is_err());

    // Invalid BCP-47 language tag.
    let bad_lang = CopyDoc {
        id: "doc-lang".to_string(),
        title: "Bad Lang".to_string(),
        path: "docs/lang.md".to_string(),
        language: Some("not_a_bcp47_tag".to_string()),
    };
    assert!(bad_lang.validate().is_err());

    // Oversized content and NUL bytes.
    let huge = "a".repeat(MAX_COPY_DOC_BYTES + 1);
    assert!(matches!(
        validate_copy_doc_content(&huge),
        Err(DocError::FileTooLarge { .. })
    ));
    assert!(matches!(
        validate_copy_doc_content("hello\0world"),
        Err(DocError::InvalidField { .. })
    ));
}

#[test]
fn adversarial_copy_doc_paths_and_symlinks_are_rejected_before_fs_access() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) = seed_project_with_composition(&tmp.path().join("traversal-proj"));
    let outside_secret = tmp.path().join("secret.md");
    fs::write(&outside_secret, "TOP SECRET").expect("write outside secret");

    let traversal_cases = [
        "../secret.md",
        "docs/../secret.md",
        "docs/nested/../../secret.md",
        "/etc/passwd",
        "/tmp/escape.md",
        "assets/escape.md",
        "zonda.json",
        "docs\\escape.md",
        "docs/./caption.md",
        "docs//caption.md",
        "/docs/caption.md",
        "docs/",
        "docs",
        "",
        "docs/.hidden.md",
        "docs/bad\0name.md",
    ];

    for bad_path in traversal_cases {
        assert!(
            matches!(
                validate_copy_doc_rel_path(bad_path),
                Err(DocError::PathTraversal { .. })
            ),
            "expected PathTraversal for `{bad_path:?}`"
        );
        assert!(
            matches!(
                resolve_copy_doc_path(&canonical_dir, bad_path),
                Err(DocError::PathTraversal { .. })
            ),
            "resolve_copy_doc_path must reject `{bad_path:?}`"
        );
        assert!(
            write_copy_doc_atomic(&canonical_dir, bad_path, "overwritten").is_err(),
            "write_copy_doc_atomic must reject `{bad_path:?}`"
        );
        assert!(
            read_copy_doc(&canonical_dir, bad_path).is_err(),
            "read_copy_doc must reject `{bad_path:?}`"
        );
    }

    // Non-Markdown extensions inside docs/ must be rejected with structured errors.
    for non_md in ["docs/notes.txt", "docs/script.MD", "docs/readme", "docs/.md"] {
        assert!(
            validate_copy_doc_rel_path(non_md).is_err(),
            "non-.md copy doc path `{non_md}` must be rejected"
        );
        assert!(
            write_copy_doc_atomic(&canonical_dir, non_md, "bad ext").is_err(),
            "write_copy_doc_atomic must reject non-.md `{non_md}`"
        );
    }

    // Outside file must remain completely untouched.
    assert_eq!(
        fs::read_to_string(&outside_secret).expect("read outside secret"),
        "TOP SECRET"
    );
    // And docs/ directory should never have been created by rejected writes.
    assert!(
        !canonical_dir.join(DOCS_DIR_NAME).exists(),
        "rejected writes must not create <project>/docs/"
    );

    // Symlinked <project>/docs escaping outside project root must be rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let outside_dir = tmp.path().join("outside-docs");
        fs::create_dir_all(&outside_dir).expect("create outside dir");
        fs::write(outside_dir.join("leak.md"), "LEAKED").expect("write leak.md");

        symlink(&outside_dir, canonical_dir.join(DOCS_DIR_NAME)).expect("symlink docs dir");
        assert!(matches!(
            resolve_copy_doc_path(&canonical_dir, "docs/leak.md"),
            Err(DocError::PathTraversal { .. })
        ));
        assert!(matches!(
            read_copy_doc(&canonical_dir, "docs/leak.md"),
            Err(DocError::PathTraversal { .. })
        ));
        assert!(matches!(
            write_copy_doc_atomic(&canonical_dir, "docs/leak.md", "pwned"),
            Err(DocError::PathTraversal { .. })
        ));
        assert_eq!(
            fs::read_to_string(outside_dir.join("leak.md")).expect("read leak.md"),
            "LEAKED"
        );

        // Replace symlinked docs/ with real dir, then symlink a single file escaping outside.
        fs::remove_file(canonical_dir.join(DOCS_DIR_NAME)).expect("remove docs symlink");
        fs::create_dir_all(canonical_dir.join(DOCS_DIR_NAME)).expect("create real docs dir");
        symlink(
            &outside_secret,
            canonical_dir.join(DOCS_DIR_NAME).join("escape.md"),
        )
        .expect("symlink escape.md");

        assert!(matches!(
            resolve_copy_doc_path(&canonical_dir, "docs/escape.md"),
            Err(DocError::PathTraversal { .. })
        ));
        assert!(matches!(
            read_copy_doc(&canonical_dir, "docs/escape.md"),
            Err(DocError::PathTraversal { .. })
        ));
        assert!(matches!(
            write_copy_doc_atomic(&canonical_dir, "docs/escape.md", "pwned"),
            Err(DocError::PathTraversal { .. })
        ));
        assert_eq!(
            fs::read_to_string(&outside_secret).expect("read outside secret"),
            "TOP SECRET"
        );
    }
}
