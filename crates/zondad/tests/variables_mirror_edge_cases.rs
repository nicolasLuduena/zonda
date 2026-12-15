use std::collections::BTreeMap;

use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, LayerProperty, Page, Project,
    TextAlignment, TextStyle, Transform2D, Variable, VariableId, VariableValue,
};
use zonda_proto::DiffOp;
use zondad::apply_diff_ops;

fn sample_project() -> Project {
    let mut project = Project::new("Mirror Var Edge", "2026-12-15T15:00:00Z").expect("new");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "layer-1".to_string(),
                        name: "Title".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 64.0,
                            y: 32.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "Hi".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 20.0,
                                font_weight: 400,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: None,
                            },
                        },
                    }],
                }],
            },
        },
    );
    project
}

#[test]
fn mirror_apply_detects_variable_state_divergence_so_resync_can_recover() {
    let mut project = sample_project();
    let var_id = VariableId::new("color.accent").expect("id");
    let red = ColorRgba::from_u8(255, 0, 0, 255);
    let blue = ColorRgba::from_u8(0, 0, 255, 255);
    let green = ColorRgba::from_u8(0, 255, 0, 255);

    let define_op = DiffOp::VariableDefined {
        variable: Variable {
            id: var_id.clone(),
            name: None,
            value: VariableValue::Color(red),
            ext: BTreeMap::new(),
        },
    };
    apply_diff_ops(&mut project, std::slice::from_ref(&define_op)).expect("define");

    // Re-applying duplicate VariableDefined must fail so DocumentMirror resyncs.
    assert!(apply_diff_ops(&mut project, &[define_op]).is_err());

    // Divergent old_value in VariableUpdated must fail.
    let divergent_update = DiffOp::VariableUpdated {
        variable_id: var_id.clone(),
        old_value: VariableValue::Color(green),
        new_value: VariableValue::Color(blue),
        old_ext: BTreeMap::new(),
        new_ext: BTreeMap::new(),
    };
    assert!(apply_diff_ops(&mut project, &[divergent_update]).is_err());

    // Divergent old_variable_id in LayerVariableBound must fail.
    let divergent_bind = DiffOp::LayerVariableBound {
        composition_id: "comp-1".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "layer-1".to_string(),
        property: LayerProperty::TextColor,
        old_variable_id: Some(var_id.clone()),
        new_variable_id: None,
    };
    assert!(apply_diff_ops(&mut project, &[divergent_bind]).is_err());
}
