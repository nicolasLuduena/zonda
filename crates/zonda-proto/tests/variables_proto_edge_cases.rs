use std::collections::BTreeMap;

use zonda_doc::{
    ColorRgba, LayerProperty, Variable, VariableId, VariableValue,
};
use zonda_proto::{Command, DiffKind, DiffOp, DocumentDiff, ProtoError, Transaction};

#[test]
fn variable_commands_and_diffs_roundtrip_json_deterministically() {
    let var_id = VariableId::new("color.accent").expect("id");
    let mut ext = BTreeMap::new();
    ext.insert(
        "org.example.meta".to_string(),
        serde_json::json!({ "slot": "primary" }),
    );
    let var = Variable {
        id: var_id.clone(),
        name: Some("Accent".to_string()),
        value: VariableValue::Color(ColorRgba::from_u8(200, 40, 60, 255)),
        ext: ext.clone(),
    };

    let tx = Transaction::new(
        "Define, update, bind, unbind variable",
        vec![
            Command::DefineVariable {
                variable: var.clone(),
            },
            Command::SetVariable {
                variable_id: var_id.clone(),
                value: VariableValue::Color(ColorRgba::from_u8(20, 80, 220, 255)),
                ext: None,
            },
            Command::BindLayerVariable {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-1".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(var_id.clone()),
            },
            Command::BindLayerVariable {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-1".to_string(),
                property: LayerProperty::TextColor,
                variable_id: None,
            },
        ],
    )
    .expect("valid tx");

    let json = tx.to_json_pretty().expect("serialize tx");
    let decoded = Transaction::from_json_str(&json).expect("decode tx");
    assert_eq!(decoded, tx);
    assert_eq!(decoded.to_json_pretty().expect("re-serialize"), json);

    let diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Variable ops".to_string(),
        ops: vec![
            DiffOp::VariableDefined { variable: var },
            DiffOp::VariableUpdated {
                variable_id: var_id.clone(),
                old_value: VariableValue::Color(ColorRgba::from_u8(200, 40, 60, 255)),
                new_value: VariableValue::Color(ColorRgba::from_u8(20, 80, 220, 255)),
                old_ext: ext.clone(),
                new_ext: ext,
            },
            DiffOp::LayerVariableBound {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-1".to_string(),
                property: LayerProperty::TextColor,
                old_variable_id: None,
                new_variable_id: Some(var_id.clone()),
            },
            DiffOp::VariableRemoved {
                variable_id: var_id,
            },
        ],
    };

    let diff_json = diff.to_json_pretty().expect("serialize diff");
    let diff_decoded = DocumentDiff::from_json_str(&diff_json).expect("decode diff");
    assert_eq!(diff_decoded, diff);
}

#[test]
fn diff_op_variable_updated_rejects_mismatched_old_and_new_types_and_invalid_ext() {
    let var_id = VariableId::new("token.x").expect("id");
    let bad_diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Bad type switch".to_string(),
        ops: vec![DiffOp::VariableUpdated {
            variable_id: var_id.clone(),
            old_value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
            new_value: VariableValue::Scalar(1.0),
            old_ext: BTreeMap::new(),
            new_ext: BTreeMap::new(),
        }],
    };
    assert!(matches!(
        bad_diff.validate(),
        Err(ProtoError::InvalidField {
            field: "diff.variable_value",
            ..
        })
    ));

    let mut bad_ext = BTreeMap::new();
    bad_ext.insert("unnamespaced".to_string(), serde_json::json!(1));
    let bad_cmd = Command::SetVariable {
        variable_id: var_id,
        value: VariableValue::Scalar(2.0),
        ext: Some(bad_ext),
    };
    assert!(bad_cmd.validate().is_err());
}
