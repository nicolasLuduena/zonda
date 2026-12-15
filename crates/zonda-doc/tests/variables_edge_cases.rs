use std::collections::BTreeMap;

use zonda_doc::{
    ColorRgba, Composition, CompositionKind, DocError, EvaluatedLayer, Layer, LayerKind,
    LayerProperty, LayerVariableBinding, MIN_FONT_SIZE, Page, Project, TextAlignment, TextStyle,
    Timeline, Transform2D, Variable, VariableId, VariableValue, eval_static_composition_pages,
};
use zonda_time::{FrameRate, Ticks};

fn text_layer(id: &str, color: ColorRgba) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x: 100.0,
            y: 50.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Text {
            text: "Literal".to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 24.0,
                font_weight: 400,
                color,
                alignment: TextAlignment::Start,
                max_width: None,
            },
        },
    }
}

fn two_page_project() -> Project {
    let mut project = Project::new("Edge Variables", "2026-12-15T15:00:00Z").expect("new");
    let white = ColorRgba::from_u8(255, 255, 255, 255);
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Multi Page".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "p1".to_string(),
                        name: "Page 1".to_string(),
                        width: 200,
                        height: 100,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![text_layer("t1", white)],
                    },
                    Page {
                        id: "p2".to_string(),
                        name: "Page 2".to_string(),
                        width: 200,
                        height: 100,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![text_layer("t2", white)],
                    },
                ],
            },
        },
    );
    project
}

#[test]
fn shared_color_variable_resolves_across_multiple_pages_and_unbind_reverts_to_literal() {
    let mut project = two_page_project();
    let accent = VariableId::new("color.shared").expect("id");
    let coral = ColorRgba::from_u8(255, 90, 70, 255);
    project.variables.insert(
        accent.clone(),
        Variable {
            id: accent.clone(),
            name: Some("Shared Accent".to_string()),
            value: VariableValue::Color(coral),
            ext: BTreeMap::new(),
        },
    );

    // Insert in reverse order via set_layer_binding and confirm deterministic canonical order.
    assert_eq!(
        project.set_layer_binding(
            "comp-1".to_string(),
            "p2".to_string(),
            "t2".to_string(),
            LayerProperty::TextColor,
            Some(accent.clone()),
        ),
        None
    );
    assert_eq!(
        project.set_layer_binding(
            "comp-1".to_string(),
            "p1".to_string(),
            "t1".to_string(),
            LayerProperty::TextColor,
            Some(accent.clone()),
        ),
        None
    );
    assert_eq!(project.variable_bindings.len(), 2);
    assert_eq!(project.variable_bindings[0].page_id, "p1");
    assert_eq!(project.variable_bindings[1].page_id, "p2");

    let pages = eval_static_composition_pages(&project, "comp-1").expect("eval pages");
    for page in &pages {
        match page.layers.first() {
            Some(EvaluatedLayer::Text(t)) => assert_eq!(t.style.color, coral),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    // Unbind page 1 and verify it falls back to literal white while page 2 keeps coral.
    assert_eq!(
        project.set_layer_binding(
            "comp-1".to_string(),
            "p1".to_string(),
            "t1".to_string(),
            LayerProperty::TextColor,
            None,
        ),
        Some(accent)
    );
    let pages_after = eval_static_composition_pages(&project, "comp-1").expect("eval pages");
    match pages_after[0].layers.first() {
        Some(EvaluatedLayer::Text(t)) => {
            assert_eq!(t.style.color, ColorRgba::from_u8(255, 255, 255, 255));
        }
        other => panic!("expected Text, got {other:?}"),
    }
    match pages_after[1].layers.first() {
        Some(EvaluatedLayer::Text(t)) => assert_eq!(t.style.color, coral),
        other => panic!("expected Text, got {other:?}"),
    }
}

#[test]
fn validation_rejects_mismatched_map_key_missing_targets_timed_comp_and_bad_ext() {
    // 1. Variable map key != Variable.id
    let mut bad_key = two_page_project();
    bad_key.variables.insert(
        VariableId::new("color.key").expect("id"),
        Variable {
            id: VariableId::new("color.other").expect("id"),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
            ext: BTreeMap::new(),
        },
    );
    assert!(matches!(
        bad_key.validate(),
        Err(DocError::InvalidField {
            field: "variables",
            ..
        })
    ));

    // 2. Binding targeting missing composition / page / layer
    let mut missing_comp = two_page_project();
    let cid = VariableId::new("color.a").expect("id");
    missing_comp.variables.insert(
        cid.clone(),
        Variable {
            id: cid.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
            ext: BTreeMap::new(),
        },
    );
    missing_comp.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-missing".to_string(),
        page_id: "p1".to_string(),
        layer_id: "t1".to_string(),
        property: LayerProperty::TextColor,
        variable_id: cid.clone(),
    });
    assert!(matches!(
        missing_comp.validate(),
        Err(DocError::MissingReference {
            kind: "composition",
            ..
        })
    ));

    // 3. Binding targeting timed composition
    let mut timed = two_page_project();
    timed.variables.insert(
        cid.clone(),
        Variable {
            id: cid.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
            ext: BTreeMap::new(),
        },
    );
    timed.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 128,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(1).expect("1s"),
                    tracks: vec![],
                },
            },
        },
    );
    timed.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-timed".to_string(),
        page_id: "p1".to_string(),
        layer_id: "t1".to_string(),
        property: LayerProperty::TextColor,
        variable_id: cid,
    });
    assert!(matches!(
        timed.validate(),
        Err(DocError::InvalidField {
            field: "variable_bindings",
            ..
        })
    ));

    // 4. Scalar below MIN_FONT_SIZE bound to TextFontSize
    let mut tiny_font = two_page_project();
    let fid = VariableId::new("scalar.tiny").expect("id");
    tiny_font.variables.insert(
        fid.clone(),
        Variable {
            id: fid.clone(),
            name: None,
            value: VariableValue::Scalar(MIN_FONT_SIZE - 0.5),
            ext: BTreeMap::new(),
        },
    );
    tiny_font.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-1".to_string(),
        page_id: "p1".to_string(),
        layer_id: "t1".to_string(),
        property: LayerProperty::TextFontSize,
        variable_id: fid,
    });
    assert!(tiny_font.validate().is_err());

    // 5. Project.ext control char key rejected
    let mut bad_ext = two_page_project();
    bad_ext
        .ext
        .insert("bad\0key".to_string(), serde_json::json!(true));
    assert!(bad_ext.validate().is_err());
}
