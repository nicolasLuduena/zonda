use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, DocError,
    EXPORTS_DIR_NAME, EvaluatedLayer, ExportFormat, Layer, LayerKind, MAX_COPY_IMPORT_BYTES, Page,
    Project, SmartMedia, Transform2D, eval_deliverable, eval_static_composition, import_image_copy,
    init_project_in_dir, load_project_dir, resolve_project_asset_path, resolve_project_export_path,
    save_project_dir, sha256_file,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .to_path_buf()
}

fn sample_fixture_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

#[test]
fn static_composition_deliverable_layer_smart_media_roundtrip_and_pure_eval_at_zero() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("static-poster");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Static Poster", "2026-12-15T10:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &sample_fixture_path(), "media-quad", None)
        .expect("import fixture png");
    assert_eq!(media.id, "media-quad");
    assert_eq!(media.width, 32);
    assert_eq!(media.height, 32);
    assert!(media.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(media.sha256.len(), 64);

    project.media.insert(media.id.clone(), media.clone());
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![
                        Layer {
                            id: "layer-visible".to_string(),
                            name: "Hero Image".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.8,
                            transform: Transform2D {
                                x: 72.0,
                                y: 52.0,
                                scale_x: 2.0,
                                scale_y: 1.0,
                                rotation_deg: 90.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-hidden".to_string(),
                            name: "Hidden Draft".to_string(),
                            visible: false,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 10.0,
                                y: 10.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        },
                    ],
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

    // Deterministic save -> reload -> re-save must be byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let first_bytes = fs::read(&saved_path).expect("read first zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave unmodified");
    let second_bytes = fs::read(&saved_path).expect("read second zonda.json");
    assert_eq!(first_bytes, second_bytes);

    // Pure evaluation at t = 0: deterministic, filters hidden layers, resolves SmartMedia metadata.
    let scene_a = eval_deliverable(&reloaded, "deliv-main").expect("eval deliverable");
    let scene_b = eval_deliverable(&reloaded, "deliv-main").expect("eval deliverable again");
    assert_eq!(scene_a, scene_b);
    assert_eq!(scene_a.time_ticks, 0);
    assert_eq!(scene_a.composition_id, "comp-main");
    assert_eq!(scene_a.page_id, "page-1");
    assert_eq!(scene_a.canvas_width, 128);
    assert_eq!(scene_a.canvas_height, 96);
    assert_eq!(scene_a.output_width, 128);
    assert_eq!(scene_a.output_height, 96);
    assert_eq!(scene_a.layers.len(), 1);
    match &scene_a.layers[0] {
        EvaluatedLayer::Image(img) => {
            assert_eq!(img.layer_id, "layer-visible");
            assert_eq!(img.media_id, "media-quad");
            assert_eq!(img.asset_path, media.asset_path);
            assert_eq!(img.source_width, 32);
            assert_eq!(img.source_height, 32);
            assert_eq!(img.opacity, 0.8);
        }
        other => panic!("expected EvaluatedLayer::Image, got {other:?}"),
    }

    // Direct composition evaluation matches deliverable evaluation when dimensions match.
    let comp_scene = eval_static_composition(&reloaded, "comp-main").expect("eval composition");
    assert_eq!(comp_scene, scene_a);
}

#[test]
fn import_small_image_copies_into_assets_without_mutating_source_checksum_or_mtime() {
    let tmp = TempDir::new().expect("tempdir");
    let source_dir = tmp.path().join("external-source");
    fs::create_dir_all(&source_dir).expect("mkdir source");
    let source_file = source_dir.join("original.png");
    fs::copy(sample_fixture_path(), &source_file).expect("copy fixture to external source");

    let before_sha = sha256_file(&source_file).expect("sha256 before");
    let before_mtime = fs::metadata(&source_file)
        .expect("metadata before")
        .modified()
        .expect("mtime before");
    let before_bytes = fs::read(&source_file).expect("read source before");

    let project_dir = tmp.path().join("project");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Import Check", "2026-12-15T10:00:00Z")
            .expect("init project");

    let imported: SmartMedia =
        import_image_copy(&canonical_dir, &source_file, "media-orig", None).expect("import");

    let after_sha = sha256_file(&source_file).expect("sha256 after");
    let after_mtime = fs::metadata(&source_file)
        .expect("metadata after")
        .modified()
        .expect("mtime after");
    let after_bytes = fs::read(&source_file).expect("read source after");

    assert_eq!(
        before_sha, after_sha,
        "source SHA-256 must never change on import"
    );
    assert_eq!(
        before_mtime, after_mtime,
        "source mtime must never change on import"
    );
    assert_eq!(before_bytes, after_bytes);

    let copied_path =
        resolve_project_asset_path(&canonical_dir, &imported.asset_path).expect("resolve asset");
    assert!(copied_path.is_file());
    assert!(copied_path.starts_with(canonical_dir.join(ASSETS_DIR_NAME)));
    assert_eq!(imported.sha256, before_sha);
    assert_eq!(imported.size_bytes, before_bytes.len() as u64);
    assert_eq!(fs::read(&copied_path).expect("read copied"), before_bytes);

    // Must be an independent copy, not a hardlink or symlink to the source file.
    assert!(
        !fs::symlink_metadata(&copied_path)
            .expect("lstat copied")
            .file_type()
            .is_symlink(),
        "copied asset must not be a symlink"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let src_ino = fs::metadata(&source_file).expect("src meta").ino();
        let dst_ino = fs::metadata(&copied_path).expect("dst meta").ino();
        assert_ne!(src_ino, dst_ino, "copied asset must not be a hardlink");
    }
}

#[test]
fn adversarial_import_rejects_oversized_corrupted_and_traversal_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Adversarial", "2026-12-15T10:00:00Z").expect("init");

    // 1. Source file larger than MAX_COPY_IMPORT_BYTES (25 MiB) is rejected before copying.
    let huge_path = tmp.path().join("huge.png");
    let huge_file = fs::File::create(&huge_path).expect("create huge");
    huge_file
        .set_len(MAX_COPY_IMPORT_BYTES + 1)
        .expect("set_len > 25 MiB");
    let err = import_image_copy(&canonical_dir, &huge_path, "media-huge", None)
        .expect_err("oversized image must be rejected");
    assert!(
        matches!(err, DocError::AssetTooLarge { actual, max } if actual > max),
        "expected AssetTooLarge, got: {err:?}"
    );

    // 2. Non-image / corrupted header is rejected without panicking.
    let garbage_path = tmp.path().join("garbage.png");
    fs::write(&garbage_path, b"not a valid png file at all").expect("write garbage");
    let err = import_image_copy(&canonical_dir, &garbage_path, "media-bad", None)
        .expect_err("corrupted image header must be rejected");
    assert!(
        matches!(err, DocError::InvalidImage { .. }),
        "expected InvalidImage, got: {err:?}"
    );

    // 3. Traversal in source path is rejected.
    let traversal_src = tmp.path().join("sub").join("..").join("garbage.png");
    let err = import_image_copy(&canonical_dir, &traversal_src, "media-trav", None)
        .expect_err("traversal source path must be rejected");
    assert!(
        matches!(err, DocError::PathTraversal { .. }),
        "expected PathTraversal, got: {err:?}"
    );

    // 4. Traversal in destination asset filename is rejected.
    for bad_name in [
        "../escape.png",
        "nested/escape.png",
        "nested\\escape.png",
        "bad\0name.png",
        "..",
        ".",
    ] {
        let err = import_image_copy(
            &canonical_dir,
            &sample_fixture_path(),
            "media-bad-name",
            Some(bad_name),
        )
        .expect_err("bad destination asset filename must be rejected");
        assert!(
            matches!(
                err,
                DocError::PathTraversal { .. } | DocError::InvalidField { .. }
            ),
            "expected path/field error for `{bad_name}`, got: {err:?}"
        );
    }

    // 5. Path traversal on asset resolution and export resolution is rejected.
    for bad_asset in [
        "../zonda.json",
        "assets/../zonda.json",
        "/etc/passwd",
        "exports/foo.png",
        "assets/bad\0.png",
    ] {
        let err = resolve_project_asset_path(&canonical_dir, bad_asset)
            .expect_err("bad asset_path must be rejected");
        assert!(
            matches!(err, DocError::PathTraversal { .. }),
            "expected PathTraversal for asset `{bad_asset}`, got: {err:?}"
        );
    }

    for bad_export in [
        "../escape.png",
        "sub/../../escape.png",
        "/tmp/escape.png",
        "bad\0.png",
        "",
    ] {
        let err = resolve_project_export_path(&canonical_dir, bad_export)
            .expect_err("bad export path must be rejected");
        assert!(
            matches!(err, DocError::PathTraversal { .. }),
            "expected PathTraversal for export `{bad_export}`, got: {err:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn adversarial_symlink_escape_for_assets_and_exports_is_rejected() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&outside).expect("mkdir outside");

    let project_dir = tmp.path().join("symlink-proj");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Symlink Proj", "2026-12-15T10:00:00Z").expect("init");

    // Symlink assets/ outside project root -> import must reject.
    symlink(&outside, canonical_dir.join(ASSETS_DIR_NAME)).expect("symlink assets");
    let import_err = import_image_copy(&canonical_dir, &sample_fixture_path(), "media-sym", None)
        .expect_err("symlinked assets/ escape must be rejected");
    assert!(
        matches!(import_err, DocError::PathTraversal { .. }),
        "expected PathTraversal, got: {import_err:?}"
    );

    // Symlink exports/ outside project root -> export path resolution must reject.
    symlink(&outside, canonical_dir.join(EXPORTS_DIR_NAME)).expect("symlink exports");
    let export_err = resolve_project_export_path(&canonical_dir, "out.png")
        .expect_err("symlinked exports/ escape must be rejected");
    assert!(
        matches!(export_err, DocError::PathTraversal { .. }),
        "expected PathTraversal, got: {export_err:?}"
    );
}

#[test]
fn adversarial_document_validation_rejects_broken_references_and_invalid_values() {
    let mut project = Project::new("Validation", "2026-12-15T10:00:00Z").expect("new project");

    // 1. Deliverable referencing non-existent Composition must fail validation and eval.
    project.deliverables.insert(
        "deliv-missing".to_string(),
        Deliverable {
            id: "deliv-missing".to_string(),
            name: "Broken".to_string(),
            composition_id: "comp-does-not-exist".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    assert!(project.validate().is_err());
    assert!(eval_deliverable(&project, "deliv-missing").is_err());

    // 2. Static Composition with 0 pages or >1 page in A2 must be rejected.
    let mut empty_comp_proj =
        Project::new("Empty Pages", "2026-12-15T10:00:00Z").expect("new project");
    empty_comp_proj.compositions.insert(
        "comp-empty".to_string(),
        Composition {
            id: "comp-empty".to_string(),
            name: "Empty".to_string(),
            body: CompositionKind::Static { pages: vec![] },
        },
    );
    assert!(empty_comp_proj.validate().is_err());
    assert!(eval_static_composition(&empty_comp_proj, "comp-empty").is_err());

    // 3. Non-finite transform / out-of-range opacity must be rejected.
    let mut nan_proj = Project::new("NaN Transform", "2026-12-15T10:00:00Z").expect("new project");
    nan_proj.media.insert(
        "m1".to_string(),
        SmartMedia {
            id: "m1".to_string(),
            kind: zonda_doc::MediaKind::Image,
            storage: zonda_doc::MediaStorage::CopiedAsset,
            asset_path: "assets/quad.png".to_string(),
            sha256: "0".repeat(64),
            size_bytes: 120,
            width: 32,
            height: 32,
            duration: None,
        },
    );
    nan_proj.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Bad".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "P1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "Bad Layer".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.5,
                        transform: Transform2D {
                            x: f32::NAN,
                            y: 0.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "m1".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    assert!(nan_proj.validate().is_err());
}
