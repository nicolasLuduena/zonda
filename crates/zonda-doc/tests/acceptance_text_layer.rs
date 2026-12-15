use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer, ExportFormat,
    Layer, LayerKind, MAX_CANVAS_DIMENSION, MAX_FONT_FAMILY_BYTES, MAX_FONT_SIZE, MAX_FONT_WEIGHT,
    MAX_TEXT_LANGUAGE_TAG_BYTES, MAX_TEXT_LAYER_BYTES, MIN_FONT_SIZE, MIN_FONT_WEIGHT, Page,
    Project, TextAlignment, TextStyle, Transform2D, eval_deliverable, eval_static_composition,
    import_image_copy, init_project_in_dir, load_project_dir, save_project_dir,
    validate_bcp47_language_tag,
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

fn make_text_style(
    font_family: &str,
    font_size: f32,
    font_weight: u16,
    color: [u8; 4],
    alignment: TextAlignment,
    max_width: Option<f32>,
) -> TextStyle {
    TextStyle {
        font_family: font_family.to_string(),
        font_size,
        font_weight,
        color: ColorRgba::from_u8(color[0], color[1], color[2], color[3]),
        alignment,
        max_width,
    }
}

#[test]
fn multilingual_text_layer_roundtrip_and_pure_eval_preserves_painters_order() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("multilingual-text-proj");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Multilingual Poster", "2026-12-15T14:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &sample_fixture_path(), "media-bg", None)
        .expect("import fixture png");
    project.media.insert(media.id.clone(), media.clone());

    let spanish_copy = "¡Hola, diseño tipográfico! áéíóúñ ÁÉÍÓÚÑ üÜ ¿¡";
    let english_copy = "Creative Studio — Wrapped Headline";

    project.compositions.insert(
        "comp-poster".to_string(),
        Composition {
            id: "comp-poster".to_string(),
            name: "Multilingual Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 400,
                    height: 240,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    layers: vec![
                        Layer {
                            id: "layer-en".to_string(),
                            name: "English Title".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 200.0,
                                y: 60.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: english_copy.to_string(),
                                language: "en".to_string(),
                                style: make_text_style(
                                    "sans-serif",
                                    24.0,
                                    700,
                                    [245, 248, 255, 255],
                                    TextAlignment::Center,
                                    Some(320.0),
                                ),
                            },
                        },
                        Layer {
                            id: "layer-img".to_string(),
                            name: "Badge Image".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 48.0,
                                y: 120.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-bg".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-es".to_string(),
                            name: "Spanish Subtitle".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.95,
                            transform: Transform2D {
                                x: 210.0,
                                y: 168.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: -3.0,
                            },
                            content: LayerKind::Text {
                                text: spanish_copy.to_string(),
                                language: "es-419".to_string(),
                                style: make_text_style(
                                    "Liberation Sans",
                                    22.0,
                                    400,
                                    [255, 220, 120, 255],
                                    TextAlignment::Start,
                                    Some(300.0),
                                ),
                            },
                        },
                        Layer {
                            id: "layer-hidden-text".to_string(),
                            name: "Hidden Draft Note".to_string(),
                            visible: false,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 100.0,
                                y: 100.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Hidden".to_string(),
                                language: "ja-JP".to_string(),
                                style: make_text_style(
                                    "sans-serif",
                                    16.0,
                                    400,
                                    [255, 255, 255, 255],
                                    TextAlignment::End,
                                    None,
                                ),
                            },
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-poster".to_string(),
        Deliverable {
            id: "deliv-poster".to_string(),
            name: "Poster PNG".to_string(),
            composition_id: "comp-poster".to_string(),
            format: ExportFormat::Png,
            width: 400,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    // Deterministic save -> reload -> re-save is byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let first_bytes = fs::read(&saved_path).expect("read first zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave unmodified");
    let second_bytes = fs::read(&saved_path).expect("read second zonda.json");
    assert_eq!(first_bytes, second_bytes);

    // Pure evaluation at t = 0 preserves interleaved painter's order and filters hidden layers.
    let scene = eval_deliverable(&reloaded, "deliv-poster").expect("eval deliverable");
    let comp_scene = eval_static_composition(&reloaded, "comp-poster").expect("eval composition");
    assert_eq!(scene, comp_scene);
    assert_eq!(scene.time_ticks, 0);
    assert_eq!(scene.layers.len(), 3);

    match &scene.layers[0] {
        EvaluatedLayer::Text(t) => {
            assert_eq!(t.layer_id, "layer-en");
            assert_eq!(t.text, english_copy);
            assert_eq!(t.language, "en");
            assert_eq!(t.style.font_weight, 700);
            assert_eq!(t.style.alignment, TextAlignment::Center);
            assert_eq!(t.style.max_width, Some(320.0));
        }
        other => panic!("expected first layer to be Text, got {other:?}"),
    }

    match &scene.layers[1] {
        EvaluatedLayer::Image(img) => {
            assert_eq!(img.layer_id, "layer-img");
            assert_eq!(img.media_id, "media-bg");
            assert_eq!(img.asset_path, media.asset_path);
        }
        other => panic!("expected second layer to be Image, got {other:?}"),
    }

    match &scene.layers[2] {
        EvaluatedLayer::Text(t) => {
            assert_eq!(t.layer_id, "layer-es");
            assert_eq!(t.text, spanish_copy);
            assert_eq!(t.language, "es-419");
            assert_eq!(t.style.alignment, TextAlignment::Start);
            assert_eq!(t.transform.rotation_deg, -3.0);
        }
        other => panic!("expected third layer to be Text, got {other:?}"),
    }
}

#[test]
fn bcp47_validation_accepts_arbitrary_valid_languages_without_two_language_enum() {
    for valid_tag in [
        "en",
        "es",
        "en-US",
        "es-AR",
        "es-419",
        "pt-BR",
        "fr-CA",
        "de-CH",
        "ja",
        "ja-JP",
        "ar",
        "zh-Hant-TW",
        "sr-Cyrl-RS",
        "ca-ES-valencia",
        "ast",
        "und",
    ] {
        validate_bcp47_language_tag(valid_tag)
            .unwrap_or_else(|err| panic!("expected valid BCP-47 tag `{valid_tag}`, got {err:?}"));
    }

    // Verify no crate in the workspace defines a hardcoded two-language `enum Language`.
    let root = repo_root();
    fn visit_rs_files(dir: &Path, found: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if entry.file_name() != "target" {
                        visit_rs_files(&path, found);
                    }
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    found.push(path);
                }
            }
        }
    }
    let mut rs_files = Vec::new();
    visit_rs_files(&root.join("crates"), &mut rs_files);
    for path in rs_files {
        if path.ends_with("acceptance_text_layer.rs") {
            continue;
        }
        let content = fs::read_to_string(&path).expect("read rs file");
        for line in content.lines() {
            let trimmed = line.trim();
            assert!(
                !trimmed.contains("enum Language"),
                "forbidden hardcoded Language enum in {}: {trimmed}",
                path.display()
            );
        }
    }
}

#[test]
fn adversarial_text_layer_rejects_oversized_and_malformed_inputs_without_panicking() {
    let make_project_with_text = |text: String, language: String, style: TextStyle| {
        let mut project = Project::new("Text Validation", "2026-12-15T14:00:00Z").expect("new");
        project.compositions.insert(
            "c1".to_string(),
            Composition {
                id: "c1".to_string(),
                name: "C1".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "P1".to_string(),
                        width: 256,
                        height: 128,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![Layer {
                            id: "t1".to_string(),
                            name: "Text".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 128.0,
                                y: 64.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text,
                                language,
                                style,
                            },
                        }],
                    }],
                },
            },
        );
        project
    };

    let valid_style = make_text_style(
        "sans-serif",
        24.0,
        400,
        [255, 255, 255, 255],
        TextAlignment::Left,
        Some(200.0),
    );

    // 1. Oversized text exceeding MAX_TEXT_LAYER_BYTES fails with TextTooLong.
    let huge = "a".repeat(MAX_TEXT_LAYER_BYTES + 1);
    let err = make_project_with_text(huge, "en".to_string(), valid_style.clone())
        .validate()
        .expect_err("oversized text must fail");
    assert!(
        matches!(err, DocError::TextTooLong { actual, max } if actual > max),
        "expected DocError::TextTooLong, got {err:?}"
    );

    // 2. NUL byte inside text content fails cleanly.
    let err = make_project_with_text("hola\0mundo".to_string(), "es".to_string(), valid_style.clone())
        .validate()
        .expect_err("NUL byte in text must fail");
    assert!(matches!(err, DocError::InvalidField { .. }));

    // 3. Malformed BCP-47 language tags fail cleanly.
    let overlong_tag = format!("en-{}", "a".repeat(MAX_TEXT_LANGUAGE_TAG_BYTES));
    for bad_tag in [
        "",
        "   ",
        "e",
        "en_US",
        "123",
        "en-",
        "-es",
        "en--US",
        "es-a",
        "../es",
        "es\0AR",
        "español",
        overlong_tag.as_str(),
    ] {
        let err = validate_bcp47_language_tag(bad_tag)
            .expect_err(&format!("malformed BCP-47 tag `{bad_tag}` must fail"));
        assert!(
            matches!(err, DocError::InvalidField { field: "layer.content.language", .. }),
            "expected InvalidField for `{bad_tag}`, got {err:?}"
        );
    }

    // 4. Out-of-range or non-finite font_size fails cleanly.
    for bad_size in [
        0.0,
        -16.0,
        MIN_FONT_SIZE - 0.5,
        MAX_FONT_SIZE + 1.0,
        f32::NAN,
        f32::INFINITY,
    ] {
        let mut style = valid_style.clone();
        style.font_size = bad_size;
        let err = make_project_with_text("Hi".to_string(), "en".to_string(), style)
            .validate()
            .expect_err("bad font_size must fail");
        assert!(matches!(err, DocError::InvalidField { .. }));
    }

    // 5. Out-of-range font_weight fails cleanly.
    for bad_weight in [MIN_FONT_WEIGHT.saturating_sub(1), MAX_FONT_WEIGHT + 1, u16::MAX] {
        let mut style = valid_style.clone();
        style.font_weight = bad_weight;
        let err = make_project_with_text("Hi".to_string(), "en".to_string(), style)
            .validate()
            .expect_err("bad font_weight must fail");
        assert!(matches!(err, DocError::InvalidField { .. }));
    }

    // 6. Invalid font_family fails cleanly.
    let huge_family = "F".repeat(MAX_FONT_FAMILY_BYTES + 1);
    for bad_family in ["", "   ", "Bad\0Font", "Line\nBreak", huge_family.as_str()] {
        let mut style = valid_style.clone();
        style.font_family = bad_family.to_string();
        let err = make_project_with_text("Hi".to_string(), "en".to_string(), style)
            .validate()
            .expect_err("bad font_family must fail");
        assert!(matches!(err, DocError::InvalidField { .. }));
    }

    // 7. Invalid max_width fails cleanly.
    for bad_width in [
        0.0,
        -50.0,
        f32::NAN,
        f32::INFINITY,
        (MAX_CANVAS_DIMENSION as f32) + 1.0,
    ] {
        let mut style = valid_style.clone();
        style.max_width = Some(bad_width);
        let err = make_project_with_text("Hi".to_string(), "en".to_string(), style)
            .validate()
            .expect_err("bad max_width must fail");
        assert!(matches!(err, DocError::InvalidField { .. }));
    }

    // 8. Invalid fill color fails cleanly.
    let mut bad_color_style = valid_style.clone();
    bad_color_style.color.r = 1.5;
    assert!(
        make_project_with_text("Hi".to_string(), "en".to_string(), bad_color_style)
            .validate()
            .is_err()
    );

    // 9. Unknown fields in untrusted JSON text layer are rejected (`deny_unknown_fields`).
    let untrusted_json = r#"{
        "schema_version": 1,
        "title": "Untrusted",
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
                                "text": "Hola",
                                "language": "es",
                                "unexpected_extra": true,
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
        }
    }"#;
    let err = Project::from_json_str(untrusted_json)
        .expect_err("unknown field in text layer JSON must be rejected");
    assert!(matches!(err, DocError::MalformedJson { .. }));
}
