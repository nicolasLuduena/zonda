use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer,
    LayerKind, MAX_TEXT_LAYER_BYTES, Page, TextAlignment, TextStyle, Transform2D, load_project_dir,
    save_project_dir,
};
use zonda_render::{compare_rgba_images, decode_png_bytes};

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

fn golden_cli_text_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join("a7_text_cli_export_golden.png")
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
fn cli_export_png_renders_en_and_es_text_layers_matching_golden_pixel_for_pixel() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("multilingual-cli-project");
    let proj_str = project_dir.to_string_lossy().to_string();

    // 1. Initialize project and import small image badge via CLI.
    let new_out = run_zonda(
        &["project", "new", "A7 Multilingual CLI", "--dir", &proj_str],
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
            "media-badge",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    // 2. Author a Composition mixing image + English (`en`) + Spanish (`es` with `áéíóúñ¿¡`) text layers.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    project.compositions.insert(
        "comp-bilingual".to_string(),
        Composition {
            id: "comp-bilingual".to_string(),
            name: "Bilingual Card".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Card".to_string(),
                    width: 400,
                    height: 200,
                    background: ColorRgba::from_u8(16, 22, 34, 255),
                    layers: vec![
                        Layer {
                            id: "badge".to_string(),
                            name: "Corner Badge".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 36.0,
                                y: 36.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-badge".to_string(),
                            },
                        },
                        Layer {
                            id: "headline-en".to_string(),
                            name: "English Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 220.0,
                                y: 56.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Global Studio Launch".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 26.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(245, 248, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(300.0),
                                },
                            },
                        },
                        Layer {
                            id: "subtitle-es".to_string(),
                            name: "Spanish Subtitle".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 200.0,
                                y: 136.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "¡Hola España! ¿Cómo estás? áéíóúñ¿¡".to_string(),
                                language: "es".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 20.0,
                                    font_weight: 400,
                                    color: ColorRgba::from_u8(255, 215, 110, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(340.0),
                                },
                            },
                        },
                    ],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-card".to_string(),
        Deliverable {
            id: "deliv-card".to_string(),
            name: "Bilingual Card PNG".to_string(),
            composition_id: "comp-bilingual".to_string(),
            format: ExportFormat::Png,
            width: 400,
            height: 200,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");

    // 3. Export via `zonda export --png`.
    let export_out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "bilingual.png",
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

    let exported_file = canonical_dir.join(EXPORTS_DIR_NAME).join("bilingual.png");
    assert!(exported_file.is_file(), "expected exported PNG on disk");

    // Repeat export on the same adapter to assert exact deterministic pixel equality.
    let repeat_out = run_zonda(
        &[
            "export",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-card",
            "--out",
            "bilingual-repeat.png",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        repeat_out.status.success(),
        "repeat zonda export --png failed:\n{}",
        String::from_utf8_lossy(&repeat_out.stderr)
    );

    let exported_img =
        decode_png_bytes(&fs::read(&exported_file).expect("read exported png")).expect("decode");
    let repeat_img = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("bilingual-repeat.png"))
            .expect("read repeat png"),
    )
    .expect("decode repeat");
    assert_eq!(
        exported_img.pixels, repeat_img.pixels,
        "repeated same-adapter zonda export --png must be pixel-identical"
    );

    let golden_img = decode_png_bytes(
        &fs::read(golden_cli_text_path()).expect("read committed CLI text golden"),
    )
    .expect("decode golden");

    assert_eq!(exported_img.width, golden_img.width);
    assert_eq!(exported_img.height, golden_img.height);
    let parity = compare_rgba_images(&exported_img, &golden_img).expect("compare cli golden");
    assert!(
        parity.max_channel_delta <= 2 && parity.psnr_db >= 45.0,
        "zonda export --png with en + es (`áéíóúñ¿¡`) text layers must match committed golden within cross-adapter Vulkan parity (Δ <= 2, PSNR >= 45 dB): {parity:?}"
    );
}

#[test]
fn cli_rejects_oversized_and_malformed_text_zonda_json_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("bad-text-project");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Bad Text", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let oversized_text = "a".repeat(MAX_TEXT_LAYER_BYTES + 16);
    let cases = [
        ("oversized text", oversized_text.as_str(), "es"),
        ("malformed BCP-47 language", "Hola", "bad_lang!"),
    ];

    for (label, text, language) in cases {
        let bad_json = serde_json::json!({
            "schema_version": 1,
            "title": "Bad Text",
            "created_at": "2026-12-15T14:00:00Z",
            "updated_at": "2026-12-15T14:00:00Z",
            "compositions": {
                "c1": {
                    "id": "c1",
                    "name": "C1",
                    "body": {
                        "kind": "static",
                        "pages": [{
                            "id": "p1",
                            "name": "P1",
                            "width": 128,
                            "height": 64,
                            "background": { "r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0 },
                            "layers": [{
                                "id": "t1",
                                "name": "T1",
                                "visible": true,
                                "opacity": 1.0,
                                "transform": { "x": 64.0, "y": 32.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                                "content": {
                                    "kind": "text",
                                    "text": text,
                                    "language": language,
                                    "style": {
                                        "font_family": "sans-serif",
                                        "font_size": 20.0,
                                        "font_weight": 400,
                                        "color": { "r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0 },
                                        "alignment": "left"
                                    }
                                }
                            }]
                        }]
                    }
                }
            },
            "deliverables": {
                "d1": {
                    "id": "d1",
                    "name": "D1",
                    "composition_id": "c1",
                    "format": "png",
                    "width": 128,
                    "height": 64
                }
            }
        });
        fs::write(
            project_dir.join("zonda.json"),
            serde_json::to_string_pretty(&bad_json).expect("serialize json"),
        )
        .expect("write bad zonda.json");

        let out = run_zonda(
            &["export", "--png", "--project", &proj_str, "--deliverable", "d1"],
            &config_dir,
            &projects_dir,
        );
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
    }
}
