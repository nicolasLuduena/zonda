use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer,
    LayerKind, Page, Transform2D, load_project_dir, save_project_dir,
};
use zonda_render::{RgbaImageBuffer, compare_rgba_images, decode_image_bytes, inspect_pdf_bytes};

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

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .output()
        .expect("execute zonda binary")
}

fn assert_non_blank(img: &RgbaImageBuffer, label: &str) {
    assert!(!img.pixels.is_empty(), "{label} pixel buffer is empty");
    let first = &img.pixels[0..4];
    let has_variation = img
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px.as_slice() != first);
    assert!(
        has_variation,
        "{label} appears blank/uniform (all pixels == {first:?})"
    );
}

fn setup_three_page_cli_project(tmp: &TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("carousel-cli");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "A8 Carousel", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    let fixture_str = fixture_quad_path().to_string_lossy().to_string();
    let import_out = run_zonda(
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
    assert!(
        import_out.status.success(),
        "zonda import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    project.compositions.insert(
        "comp-carousel".to_string(),
        Composition {
            id: "comp-carousel".to_string(),
            name: "Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "slide-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(20, 35, 75, 255),
                        layers: vec![Layer {
                            id: "l1".to_string(),
                            name: "Quad 1".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 2.0,
                                scale_y: 2.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "slide-2".to_string(),
                        name: "Slide 2".to_string(),
                        width: 160,
                        height: 120,
                        background: ColorRgba::from_u8(80, 25, 45, 255),
                        layers: vec![Layer {
                            id: "l2".to_string(),
                            name: "Quad 2".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.85,
                            transform: Transform2D {
                                x: 88.0,
                                y: 60.0,
                                scale_x: 2.2,
                                scale_y: 1.5,
                                rotation_deg: 90.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "slide-3".to_string(),
                        name: "Slide 3".to_string(),
                        width: 96,
                        height: 128,
                        background: ColorRgba::from_u8(20, 70, 40, 255),
                        layers: vec![Layer {
                            id: "l3".to_string(),
                            name: "Quad 3".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 48.0,
                                y: 68.0,
                                scale_x: 1.8,
                                scale_y: 2.2,
                                rotation_deg: 180.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                ],
            },
        },
    );
    project.deliverables.insert(
        "deliv-carousel".to_string(),
        Deliverable {
            id: "deliv-carousel".to_string(),
            name: "Carousel Deck".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Pdf,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");

    (canonical_dir, config_dir, projects_dir)
}

#[test]
fn cli_exports_three_page_static_composition_to_png_jpg_webp_and_pdf() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, config_dir, projects_dir) = setup_three_page_cli_project(&tmp);
    let proj_str = canonical_dir.to_string_lossy().to_string();
    let exports_dir = canonical_dir.join(EXPORTS_DIR_NAME);

    // 1. Export PNG (lossless references for all 3 pages).
    let png_out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        png_out.status.success(),
        "zonda export --png failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&png_out.stdout),
        String::from_utf8_lossy(&png_out.stderr)
    );

    let expected_dims = [(128u32, 96u32), (160u32, 120u32), (96u32, 128u32)];
    let mut png_refs = Vec::new();
    for (idx, (w, h)) in expected_dims.iter().enumerate() {
        let path = exports_dir.join(format!("deliv-carousel-page-{:02}.png", idx + 1));
        assert!(path.is_file(), "missing expected PNG {}", path.display());
        let img = decode_image_bytes(&fs::read(&path).expect("read png")).expect("decode png");
        assert_eq!((img.width, img.height), (*w, *h));
        assert_non_blank(&img, &format!("cli png page {}", idx + 1));
        png_refs.push(img);
    }
    assert_ne!(png_refs[0], png_refs[1]);
    assert_ne!(png_refs[1], png_refs[2]);
    assert_ne!(png_refs[0], png_refs[2]);

    // 2. Export JPG and compare decoded pages against lossless PNG references (PSNR >= 35 dB).
    let jpg_out = run_zonda(
        &[
            "export",
            "--jpg",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        jpg_out.status.success(),
        "zonda export --jpg failed:\nstderr:\n{}",
        String::from_utf8_lossy(&jpg_out.stderr)
    );
    let mut jpg_imgs = Vec::new();
    for (idx, (w, h)) in expected_dims.iter().enumerate() {
        let path = exports_dir.join(format!("deliv-carousel-page-{:02}.jpg", idx + 1));
        assert!(path.is_file(), "missing expected JPG {}", path.display());
        let bytes = fs::read(&path).expect("read jpg");
        assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        let img = decode_image_bytes(&bytes).expect("decode jpg");
        assert_eq!((img.width, img.height), (*w, *h));
        assert_non_blank(&img, &format!("cli jpg page {}", idx + 1));
        let metrics = compare_rgba_images(&png_refs[idx], &img).expect("compare jpg");
        assert!(
            metrics.psnr_db >= 35.0,
            "CLI JPG page {} PSNR {:.2} dB < 35 dB",
            idx + 1,
            metrics.psnr_db
        );
        jpg_imgs.push(img);
    }
    assert_ne!(jpg_imgs[0], jpg_imgs[1]);
    assert_ne!(jpg_imgs[1], jpg_imgs[2]);
    assert_ne!(jpg_imgs[0], jpg_imgs[2]);

    // 3. Export WebP and compare decoded pages against lossless PNG references (PSNR >= 35 dB).
    let webp_out = run_zonda(
        &[
            "export",
            "--webp",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        webp_out.status.success(),
        "zonda export --webp failed:\nstderr:\n{}",
        String::from_utf8_lossy(&webp_out.stderr)
    );
    let mut webp_imgs = Vec::new();
    for (idx, (w, h)) in expected_dims.iter().enumerate() {
        let path = exports_dir.join(format!("deliv-carousel-page-{:02}.webp", idx + 1));
        assert!(path.is_file(), "missing expected WebP {}", path.display());
        let bytes = fs::read(&path).expect("read webp");
        assert!(bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP");
        let img = decode_image_bytes(&bytes).expect("decode webp");
        assert_eq!((img.width, img.height), (*w, *h));
        assert_non_blank(&img, &format!("cli webp page {}", idx + 1));
        let metrics = compare_rgba_images(&png_refs[idx], &img).expect("compare webp");
        assert!(
            metrics.psnr_db >= 35.0,
            "CLI WebP page {} PSNR {:.2} dB < 35 dB",
            idx + 1,
            metrics.psnr_db
        );
        webp_imgs.push(img);
    }
    assert_ne!(webp_imgs[0], webp_imgs[1]);
    assert_ne!(webp_imgs[1], webp_imgs[2]);
    assert_ne!(webp_imgs[0], webp_imgs[2]);

    // 4. Export multi-page PDF and verify 3-page structure, order, and dimensions.
    let pdf_out = run_zonda(
        &[
            "export",
            "--pdf",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        pdf_out.status.success(),
        "zonda export --pdf failed:\nstderr:\n{}",
        String::from_utf8_lossy(&pdf_out.stderr)
    );
    let pdf_path = exports_dir.join("deliv-carousel.pdf");
    assert!(pdf_path.is_file(), "missing expected PDF {}", pdf_path.display());
    let pdf_bytes = fs::read(&pdf_path).expect("read pdf");
    let inspection = inspect_pdf_bytes(&pdf_bytes).expect("inspect pdf");
    assert_eq!(inspection.page_count, 3);
    assert_eq!(
        inspection
            .pages
            .iter()
            .map(|p| (p.width_pt, p.height_pt))
            .collect::<Vec<_>>(),
        expected_dims.to_vec()
    );

    // 5. Export into an explicit validated output directory via `--out-dir`.
    let custom_out_dir = tmp.path().join("validated-out");
    fs::create_dir_all(&custom_out_dir).expect("mkdir custom_out_dir");
    let custom_dir_str = custom_out_dir.to_string_lossy().to_string();
    let dir_out = run_zonda(
        &[
            "export",
            "--pdf",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
            "--out-dir",
            &custom_dir_str,
            "--out",
            "deck.pdf",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        dir_out.status.success(),
        "zonda export --pdf --out-dir failed:\nstderr:\n{}",
        String::from_utf8_lossy(&dir_out.stderr)
    );
    assert!(custom_out_dir.join("deck.pdf").is_file());
}

#[test]
fn cli_rejects_traversal_and_conflicting_format_flags_before_creating_files() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, config_dir, projects_dir) = setup_three_page_cli_project(&tmp);
    let proj_str = canonical_dir.to_string_lossy().to_string();
    let exports_dir = canonical_dir.join(EXPORTS_DIR_NAME);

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

    // 1. Traversal `--out` across all new formats fails before creating `exports/` or any file.
    for (flag, bad_out) in [
        ("--png", "../escape.png"),
        ("--jpg", "nested/../../escape.jpg"),
        ("--webp", "../escape.webp"),
        ("--pdf", "../escape.pdf"),
    ] {
        let out = run_zonda(
            &[
                "export",
                flag,
                "--project",
                &proj_str,
                "--deliverable",
                "deliv-carousel",
                "--out",
                bad_out,
            ],
            &config_dir,
            &projects_dir,
        );
        assert_clean_failure(&out, &format!("traversal {flag} {bad_out}"));
        assert!(
            !exports_dir.exists(),
            "rejected traversal {flag} {bad_out} must not create exports/"
        );
    }

    // 2. Absolute `--out` outside `exports/` is rejected before creating files.
    let abs_escape = tmp.path().join("abs-escape.pdf");
    let abs_str = abs_escape.to_string_lossy().to_string();
    let out = run_zonda(
        &[
            "export",
            "--pdf",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
            "--out",
            &abs_str,
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "absolute --out pdf");
    assert!(!abs_escape.exists());
    assert!(!exports_dir.exists());

    // 3. Traversal in `--out-dir` is rejected before creating files.
    let bad_dir = tmp.path().join("sub").join("..").join("escaped-dir");
    let bad_dir_str = bad_dir.to_string_lossy().to_string();
    let out = run_zonda(
        &[
            "export",
            "--jpg",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
            "--out-dir",
            &bad_dir_str,
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "traversal --out-dir");
    assert!(!tmp.path().join("escaped-dir").exists());

    // 4. Multiple simultaneous format flags fail cleanly with a structured error.
    let out = run_zonda(
        &[
            "export",
            "--png",
            "--jpg",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&out, "conflicting --png --jpg");
    assert!(!exports_dir.exists());

    // 5. Symlinked `exports/` escaping the project root is rejected before writing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside-target");
        fs::create_dir_all(&outside).expect("mkdir outside");
        symlink(&outside, &exports_dir).expect("symlink exports");

        for flag in ["--jpg", "--webp", "--pdf"] {
            let out = run_zonda(
                &[
                    "export",
                    flag,
                    "--project",
                    &proj_str,
                    "--deliverable",
                    "deliv-carousel",
                ],
                &config_dir,
                &projects_dir,
            );
            assert_clean_failure(&out, &format!("symlink escape {flag}"));
        }
        assert!(
            fs::read_dir(&outside).expect("read outside").next().is_none(),
            "symlink escape must not create any files outside project"
        );
    }
}
