use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Page,
    init_project_in_dir, load_project_dir, resolve_project_export_path, save_project_dir,
};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn fixture_quad_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

#[test]
fn cli_import_and_export_work_hermetically_without_home_and_auto_select_sole_deliverable() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("hermetic-export");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Hermetic", "2026-12-15T10:00:00Z").expect("init");

    // 1. `zonda import` works with HOME / XDG_CONFIG_HOME / ZONDA_* completely unset.
    let import_out = Command::new(zonda_bin())
        .args([
            "import",
            fixture_quad_path().to_string_lossy().as_ref(),
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
        ])
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("ZONDA_CONFIG_DIR")
        .env_remove("ZONDA_PROJECTS_DIR")
        .output()
        .expect("run zonda import");
    assert!(
        import_out.status.success(),
        "hermetic zonda import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    // 2. Duplicate explicit `--id` fails cleanly without overwriting existing SmartMedia.
    let (_, loaded) = load_project_dir(&canonical_dir).expect("load");
    let first_id = loaded.media.keys().next().expect("media key").clone();
    let dup_out = Command::new(zonda_bin())
        .args([
            "import",
            fixture_quad_path().to_string_lossy().as_ref(),
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
            "--id",
            &first_id,
        ])
        .env_remove("HOME")
        .output()
        .expect("run duplicate import");
    assert!(!dup_out.status.success());

    // 3. Export with 0 deliverables fails cleanly and does not create `exports/`.
    let no_deliv = Command::new(zonda_bin())
        .args([
            "export",
            "--png",
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
        ])
        .env_remove("HOME")
        .output()
        .expect("run export with no deliverables");
    assert!(!no_deliv.status.success());
    assert!(!canonical_dir.join(EXPORTS_DIR_NAME).exists());

    // Validating an export path alone must also be read-only (no stray `exports/` directory).
    let _ = resolve_project_export_path(&canonical_dir, "nested/poster.png").expect("resolve");
    assert!(!canonical_dir.join(EXPORTS_DIR_NAME).exists());

    // 4. Add a sole Deliverable -> `zonda export --png` auto-selects it and writes `<id>.png`.
    let (_, mut doc) = load_project_dir(&canonical_dir).expect("load");
    doc.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "C1".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "P1".to_string(),
                    width: 32,
                    height: 32,
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers: vec![],
                }],
            },
        },
    );
    doc.deliverables.insert(
        "sole-deliv".to_string(),
        Deliverable {
            id: "sole-deliv".to_string(),
            name: "Sole".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 32,
            height: 32,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &doc).expect("save");

    let export_out = Command::new(zonda_bin())
        .args([
            "export",
            "--png",
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
        ])
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("ZONDA_CONFIG_DIR")
        .env_remove("ZONDA_PROJECTS_DIR")
        .output()
        .expect("run hermetic export");
    assert!(
        export_out.status.success(),
        "hermetic export failed: {}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    assert!(
        canonical_dir
            .join(EXPORTS_DIR_NAME)
            .join("sole-deliv.png")
            .is_file()
    );

    // 5. Adding a second Deliverable makes omitted `--deliverable` return an ambiguous error.
    doc.deliverables.insert(
        "second-deliv".to_string(),
        Deliverable {
            id: "second-deliv".to_string(),
            name: "Second".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 32,
            height: 32,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &doc).expect("save");
    let ambig_out = Command::new(zonda_bin())
        .args([
            "export",
            "--png",
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
        ])
        .env_remove("HOME")
        .output()
        .expect("run ambiguous export");
    assert!(!ambig_out.status.success());
    assert!(
        String::from_utf8_lossy(&ambig_out.stderr).contains("pass --deliverable"),
        "stderr: {}",
        String::from_utf8_lossy(&ambig_out.stderr)
    );
}

#[test]
fn cli_import_explicit_name_collision_with_different_content_preserves_original_asset() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("collision-proj");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Collision CLI", "2026-12-15T10:00:00Z").expect("init");

    // First import using explicit `--name shared.png`.
    let first = Command::new(zonda_bin())
        .args([
            "import",
            fixture_quad_path().to_string_lossy().as_ref(),
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
            "--id",
            "media-a",
            "--name",
            "shared.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("import media-a");
    assert!(
        first.status.success(),
        "first import failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    let asset_path = canonical_dir.join("assets").join("shared.png");
    let original_bytes = std::fs::read(&asset_path).expect("read original shared.png");

    // Build a second distinct valid PNG on disk.
    let second_src = tmp.path().join("other.png");
    let second_buf = zonda_render::RgbaImageBuffer::new(2, 2, vec![10u8; 16]).expect("buf");
    let second_png = zonda_render::encode_png_bytes(&second_buf).expect("encode");
    std::fs::write(&second_src, &second_png).expect("write second png");

    // Second import with different media-id but colliding `--name shared.png` must fail cleanly.
    let second = Command::new(zonda_bin())
        .args([
            "import",
            second_src.to_string_lossy().as_ref(),
            "--project",
            canonical_dir.to_string_lossy().as_ref(),
            "--id",
            "media-b",
            "--name",
            "shared.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("import media-b");
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("already in use with different content"),
        "stderr:\n{stderr}"
    );
    assert_eq!(
        std::fs::read(&asset_path).expect("read after rejected import"),
        original_bytes,
        "original asset bytes must not be overwritten"
    );

    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert!(reloaded.media.contains_key("media-a"));
    assert!(!reloaded.media.contains_key("media-b"));
}
