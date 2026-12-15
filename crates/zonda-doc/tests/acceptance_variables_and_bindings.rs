use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer, ExportFormat,
    Layer, LayerKind, LayerProperty, LayerVariableBinding, MAX_FONT_SIZE, MAX_VARIABLE_ID_BYTES,
    MAX_VARIABLE_STRING_BYTES, MIN_FONT_SIZE, Page, Project, TextAlignment, TextStyle, Transform2D,
    Variable, VariableId, VariableType, VariableValue, eval, eval_deliverable,
    eval_static_composition, import_image_copy, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_time::Ticks;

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

fn make_text_layer(id: &str, text: &str, color: [u8; 4]) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Text {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x: 160.0,
            y: 80.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Text {
            text: text.to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 32.0,
                font_weight: 700,
                color: ColorRgba::from_u8(color[0], color[1], color[2], color[3]),
                alignment: TextAlignment::Center,
                max_width: Some(280.0),
            },
        },
    }
}

fn seed_project_with_text_and_image(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A6 Variables Core", "2026-12-15T15:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &sample_fixture_path(), "media-quad", None)
        .expect("import fixture png");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 320,
                    height: 160,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    layers: vec![
                        Layer {
                            id: "layer-img".to_string(),
                            name: "Background Quad".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 40.0,
                                y: 40.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        },
                        make_text_layer("layer-headline", "Literal Headline", [255, 255, 255, 255]),
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 160,
            copy_docs: Vec::new(),
        },
    );

    (canonical_dir, project)
}

#[test]
fn generic_variables_namespaced_ext_and_layer_bindings_roundtrip_and_resolve_in_eval() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = seed_project_with_text_and_image(&tmp, "variables-eval");

    let color_id = VariableId::new("color.accent").expect("valid color var id");
    let font_id = VariableId::new("font.heading").expect("valid font var id");
    let size_id = VariableId::new("size.heading").expect("valid scalar var id");
    let text_id = VariableId::new("copy.title").expect("valid string var id");
    let opacity_id = VariableId::new("opacity.badge").expect("valid opacity var id");

    let bound_color = ColorRgba::from_u8(230, 40, 60, 255);
    let mut color_ext = BTreeMap::new();
    color_ext.insert(
        "org.example.tokens".to_string(),
        serde_json::json!({ "group": "accent", "slot": 1 }),
    );

    project.variables.insert(
        color_id.clone(),
        Variable {
            id: color_id.clone(),
            name: Some("Accent Color".to_string()),
            value: VariableValue::Color(bound_color),
            ext: color_ext,
        },
    );
    project.variables.insert(
        font_id.clone(),
        Variable {
            id: font_id.clone(),
            name: Some("Heading Font".to_string()),
            value: VariableValue::Font("Liberation Sans".to_string()),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        size_id.clone(),
        Variable {
            id: size_id.clone(),
            name: None,
            value: VariableValue::Scalar(48.0),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        text_id.clone(),
        Variable {
            id: text_id.clone(),
            name: Some("Headline Copy".to_string()),
            value: VariableValue::String("Resolved Token Headline".to_string()),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        opacity_id.clone(),
        Variable {
            id: opacity_id.clone(),
            name: None,
            value: VariableValue::Scalar(0.5),
            ext: BTreeMap::new(),
        },
    );

    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextColor,
        variable_id: color_id.clone(),
    });
    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextFontFamily,
        variable_id: font_id.clone(),
    });
    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextFontSize,
        variable_id: size_id.clone(),
    });
    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextContent,
        variable_id: text_id.clone(),
    });
    project.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-img".to_string(),
        property: LayerProperty::Opacity,
        variable_id: opacity_id.clone(),
    });

    // Save -> reload -> re-save is byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let first_bytes = fs::read(&saved_path).expect("read zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("re-save unmodified");
    let second_bytes = fs::read(&saved_path).expect("read second zonda.json");
    assert_eq!(first_bytes, second_bytes);

    // Pure evaluation resolves all bound Variables into evaluated layers.
    let scene = eval_deliverable(&reloaded, "deliv-main").expect("eval deliverable");
    let static_scene = eval_static_composition(&reloaded, "comp-main").expect("eval static comp");
    let frame = eval(&reloaded, "comp-main", Ticks::ZERO).expect("eval at t=0");
    assert_eq!(scene, static_scene);
    assert_eq!(frame.layers, scene.layers);
    assert_eq!(scene.layers.len(), 2);

    match &scene.layers[0] {
        EvaluatedLayer::Image(img) => {
            assert_eq!(img.layer_id, "layer-img");
            assert_eq!(img.opacity, 0.5);
        }
        other => panic!("expected first layer Image, got {other:?}"),
    }

    match &scene.layers[1] {
        EvaluatedLayer::Text(text_layer) => {
            assert_eq!(text_layer.layer_id, "layer-headline");
            assert_eq!(text_layer.text, "Resolved Token Headline");
            assert_eq!(text_layer.style.color, bound_color);
            assert_eq!(text_layer.style.font_family, "Liberation Sans");
            assert_eq!(text_layer.style.font_size, 48.0);
        }
        other => panic!("expected second layer Text, got {other:?}"),
    }

    // Lookup helpers return expected variable and binding.
    assert_eq!(
        reloaded.variable("color.accent").map(|v| v.value_type()),
        Some(VariableType::Color)
    );
    assert_eq!(
        reloaded.layer_binding(
            "comp-main",
            "page-1",
            "layer-headline",
            LayerProperty::TextColor
        ),
        Some(&color_id)
    );
}

#[test]
fn validation_rejects_undefined_variable_type_mismatch_and_invalid_binding_targets() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, base) = seed_project_with_text_and_image(&tmp, "invalid-bindings");

    // 1. Binding referencing undefined VariableId.
    let mut missing_var = base.clone();
    missing_var.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextColor,
        variable_id: VariableId::new("color.does_not_exist").expect("valid id syntax"),
    });
    assert!(matches!(
        missing_var.validate(),
        Err(DocError::MissingReference {
            kind: "variable",
            ..
        })
    ));

    // 2. Binding referencing Variable of wrong type (String bound to TextColor).
    let mut wrong_type = base.clone();
    let str_id = VariableId::new("copy.label").expect("id");
    wrong_type.variables.insert(
        str_id.clone(),
        Variable {
            id: str_id.clone(),
            name: None,
            value: VariableValue::String("not a color".to_string()),
            ext: BTreeMap::new(),
        },
    );
    wrong_type.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextColor,
        variable_id: str_id,
    });
    assert!(matches!(
        wrong_type.validate(),
        Err(DocError::VariableTypeMismatch {
            expected: VariableType::Color,
            actual: VariableType::String,
            ..
        })
    ));

    // 3. Binding TextColor onto an Image layer is rejected.
    let mut unsupported_target = base.clone();
    let color_id = VariableId::new("color.primary").expect("id");
    unsupported_target.variables.insert(
        color_id.clone(),
        Variable {
            id: color_id.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(10, 20, 30, 255)),
            ext: BTreeMap::new(),
        },
    );
    unsupported_target
        .variable_bindings
        .push(LayerVariableBinding {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-img".to_string(),
            property: LayerProperty::TextColor,
            variable_id: color_id.clone(),
        });
    assert!(matches!(
        unsupported_target.validate(),
        Err(DocError::UnsupportedBindingTarget {
            property: LayerProperty::TextColor,
            ..
        })
    ));

    // 4. Duplicate binding on the same (composition, page, layer, property) is rejected.
    let mut duplicate_binding = base.clone();
    duplicate_binding.variables.insert(
        color_id.clone(),
        Variable {
            id: color_id.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(10, 20, 30, 255)),
            ext: BTreeMap::new(),
        },
    );
    for _ in 0..2 {
        duplicate_binding
            .variable_bindings
            .push(LayerVariableBinding {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-headline".to_string(),
                property: LayerProperty::TextColor,
                variable_id: color_id.clone(),
            });
    }
    assert!(matches!(
        duplicate_binding.validate(),
        Err(DocError::InvalidField {
            field: "variable_bindings",
            ..
        })
    ));

    // 5. Out-of-range scalar bound to Opacity or TextFontSize is rejected.
    let mut bad_opacity = base.clone();
    let op_id = VariableId::new("scalar.bad_opacity").expect("id");
    bad_opacity.variables.insert(
        op_id.clone(),
        Variable {
            id: op_id.clone(),
            name: None,
            value: VariableValue::Scalar(1.5),
            ext: BTreeMap::new(),
        },
    );
    bad_opacity.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-img".to_string(),
        property: LayerProperty::Opacity,
        variable_id: op_id,
    });
    assert!(bad_opacity.validate().is_err());

    let mut bad_font_size = base;
    let fs_id = VariableId::new("scalar.bad_size").expect("id");
    bad_font_size.variables.insert(
        fs_id.clone(),
        Variable {
            id: fs_id.clone(),
            name: None,
            value: VariableValue::Scalar(MAX_FONT_SIZE + 1.0),
            ext: BTreeMap::new(),
        },
    );
    bad_font_size.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-main".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-headline".to_string(),
        property: LayerProperty::TextFontSize,
        variable_id: fs_id,
    });
    assert!(bad_font_size.validate().is_err());
    const { assert!(MIN_FONT_SIZE > 0.0) };
}

#[test]
fn adversarial_variable_bounds_and_namespaced_ext_validation() {
    // Reject empty, whitespace, traversal, NUL, and overly long VariableIds.
    for bad in [
        "",
        "   ",
        "has space",
        "../escape",
        "a/b",
        "a\\b",
        "bad\0id",
        &"x".repeat(MAX_VARIABLE_ID_BYTES + 1),
    ] {
        assert!(
            VariableId::new(bad).is_err(),
            "VariableId `{bad}` should be rejected"
        );
    }

    // Reject overly long string token value, NUL byte, non-finite scalar, invalid color, empty font.
    assert!(matches!(
        VariableValue::String("a".repeat(MAX_VARIABLE_STRING_BYTES + 1)).validate(),
        Err(DocError::VariableStringTooLong { .. })
    ));
    assert!(VariableValue::String("bad\0text".to_string()).validate().is_err());
    assert!(VariableValue::Scalar(f32::NAN).validate().is_err());
    assert!(VariableValue::Scalar(f32::INFINITY).validate().is_err());
    assert!(
        VariableValue::Color(ColorRgba {
            r: 1.2,
            g: 0.0,
            b: 0.0,
            a: 1.0
        })
        .validate()
        .is_err()
    );
    assert!(VariableValue::Font("   ".to_string()).validate().is_err());

    // Reject non-namespaced ext key on Variable (must have >= 2 dot-separated non-empty segments).
    let id = VariableId::new("color.test").expect("valid id");
    for bad_ns in ["", "unnamespaced", ".leading", "trailing.", "a..b", "bad ns.key"] {
        let mut ext = BTreeMap::new();
        ext.insert(bad_ns.to_string(), serde_json::json!(1));
        let var = Variable {
            id: id.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(0, 0, 0, 255)),
            ext,
        };
        assert!(
            var.validate().is_err(),
            "Variable.ext namespace `{bad_ns}` must be rejected"
        );
    }

    // Reject unknown fields in untrusted JSON for Variable and LayerVariableBinding.
    let rogue_json = r#"{
        "schema_version": 1,
        "title": "Rogue",
        "created_at": "2026-12-15T15:00:00Z",
        "updated_at": "2026-12-15T15:00:00Z",
        "variables": {
            "color.a": {
                "id": "color.a",
                "value": { "type": "color", "value": { "r": 1.0, "g": 0.0, "b": 0.0, "a": 1.0 } },
                "unexpected": true
            }
        }
    }"#;
    assert!(Project::from_json_str(rogue_json).is_err());
}

#[test]
fn zonda_doc_core_contains_zero_marketing_or_brand_kit_concepts() {
    let doc_src = repo_root().join("crates").join("zonda-doc").join("src");
    let mut rs_files = Vec::new();
    for entry in fs::read_dir(&doc_src).expect("read crates/zonda-doc/src") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            rs_files.push(path);
        }
    }
    assert!(!rs_files.is_empty());

    let forbidden_terms = [
        "brand_kit",
        "brandkit",
        "brand kit",
        "instagram",
        "tiktok",
        "youtube",
        "linkedin",
        "social_platform",
        "marketing",
        "campaign_pack",
    ];

    for path in rs_files {
        let content = fs::read_to_string(&path).expect("read zonda-doc src file");
        let lower = content.to_ascii_lowercase();
        for term in forbidden_terms {
            assert!(
                !lower.contains(term),
                "ADR-0001 firewall violation: forbidden term `{term}` found in {}",
                path.display()
            );
        }
    }
}
