use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer,
    LayerKind, Page, Transform2D, load_project_dir, save_project_dir, sha256_file,
};
use zonda_render::decode_png_bytes;

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn golden_png_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join("a2_static_export_golden.png")
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .output()
        .expect("execute zonda binary")
}

#[test]
fn cli_import_and_export_png_matches_golden_pixel_for_pixel() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("tracer-project");

    // Prepare an external source image so we can verify SHA-256 and mtime stay untouched.
    let src_dir = tmp.path().join("source-media");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    let src_image = src_dir.join("quad.png");
    fs::copy(fixture_quad_path(), &src_image).expect("copy fixture");
    let src_sha_before = sha256_file(&src_image).expect("sha256 before");
    let src_mtime_before = fs::metadata(&src_image)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    // 1. Create the project via CLI.
    let proj_str = project_dir.to_string_lossy().to_string();
    let new_out = run_zonda(
        &["project", "new", "A2 Tracer", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    // 2. Import the image via `zonda import`.
    let src_str = src_image.to_string_lossy().to_string();
    let import_out = run_zonda(
        &[
            "import",
            &src_str,
            "--project",
            &proj_str,
            "--id",
            "media-quad",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_out.status.success(),
        "zonda import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    // Verify source file was NOT mutated on disk.
    let src_sha_after = sha256_file(&src_image).expect("sha256 after");
    let src_mtime_after = fs::metadata(&src_image)
        .expect("meta after")
        .modified()
        .expect("mtime after");
    assert_eq!(src_sha_before, src_sha_after);
    assert_eq!(src_mtime_before, src_mtime_after);

    // 3. Place the imported SmartMedia into a 1-Page static Composition + Deliverable.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    assert!(project.media.contains_key("media-quad"));

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Quad".to_string(),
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
                    }],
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
    save_project_dir(&canonical_dir, &project).expect("save project");

    // 4. Export via `zonda export --png`.
    let export_out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-main",
            "--out",
            "poster.png",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        export_out.status.success(),
        "zonda export --png failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&export_out.stdout),
        String::from_utf8_lossy(&export_out.stderr)
    );

    let exported_file = canonical_dir.join(EXPORTS_DIR_NAME).join("poster.png");
    assert!(
        exported_file.is_file(),
        "expected exported PNG at {}",
        exported_file.display()
    );

    let exported_bytes = fs::read(&exported_file).expect("read exported png");
    let exported_img = decode_png_bytes(&exported_bytes).expect("decode exported png");
    let golden_img =
        decode_png_bytes(&fs::read(golden_png_path()).expect("read golden")).expect("decode golden");

    assert_eq!(exported_img.width, golden_img.width);
    assert_eq!(exported_img.height, golden_img.height);
    assert_eq!(
        exported_img.pixels, golden_img.pixels,
        "zonda export --png must match committed golden pixel-for-pixel"
    );
}

#[test]
fn cli_rejects_path_traversal_on_import_and_export_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("sec-project");

    let proj_str = project_dir.to_string_lossy().to_string();
    let new_out = run_zonda(
        &["project", "new", "Sec Project", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let assert_clean_failure = |out: &Output, label: &str| {
        assert!(
            !out.status.success(),
            "{label} should have failed, stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("panicked at"),
            "{label} panicked:\n{stderr}"
        );
        assert!(!stderr.trim().is_empty(), "{label} printed empty stderr");
    };

    // 1. Traversal in `zonda import` source path.
    let bad_src = tmp.path().join("a").join("..").join("quad.png");
    let bad_src_str = bad_src.to_string_lossy().to_string();
    let out = run_zonda(
        &["import", &bad_src_str, "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "import traversal source");

    // 2. Traversal in `zonda import --name`.
    let fixture_str = fixture_quad_path().to_string_lossy().to_string();
    let out = run_zonda(
        &[
            "import",
            &fixture_str,
            "--project",
            &proj_str,
            "--name",
            "../escaped.png",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "import traversal --name");

    // Import valid asset & wire deliverable so export path checks run against a valid document.
    let ok_import = run_zonda(
        &[
            "import",
            &fixture_str,
            "--project",
            &proj_str,
            "--id",
            "media-quad",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(ok_import.status.success());
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load");
    project.compositions.insert(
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
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );
    project.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "D1".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 32,
            height: 32,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");

    // 3. Traversal in `zonda export --png --out`.
    let out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "d1",
            "--out",
            "../escaped.png",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "export traversal --out");
    assert!(!canonical_dir.join("escaped.png").exists());

    // 4. Absolute path in `zonda export --png --out`.
    let abs_escape = tmp.path().join("abs-escape.png");
    let abs_str = abs_escape.to_string_lossy().to_string();
    let out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "d1",
            "--out",
            &abs_str,
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "export absolute --out");
    assert!(!abs_escape.exists());

    // 5. Missing `--png` flag fails cleanly without panicking.
    let out = run_zonda(
        &["export", "--project", &proj_str, "--deliverable", "d1"],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "export without --png");
}
