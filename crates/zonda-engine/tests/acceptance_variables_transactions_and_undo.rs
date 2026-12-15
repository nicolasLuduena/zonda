use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat, Layer,
    LayerKind, LayerProperty, PROJECT_FILE_NAME, Page, Project, TextAlignment, TextStyle,
    Transform2D, Variable, VariableId, VariableType, VariableValue, eval_deliverable,
    init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine};
use zonda_proto::{Command, DiffKind, Transaction};

fn seed_text_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A6 Engine Variables", "2026-12-15T15:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 256,
                    height: 128,
                    background: ColorRgba::from_u8(10, 12, 18, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Title".to_string(),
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
                            text: "TOKEN".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 40.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(220.0),
                            },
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
            name: "Title PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 128,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

fn resolved_title_color(project: &Project) -> ColorRgba {
    let scene = eval_deliverable(project, "deliv-main").expect("eval deliverable");
    match scene.layers.first() {
        Some(EvaluatedLayer::Text(t)) => t.style.color,
        other => panic!("expected evaluated Text layer, got {other:?}"),
    }
}

#[test]
fn define_set_and_bind_variable_transactions_are_atomic_and_reversible_via_undo_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = seed_text_project(&tmp, "undo-rebind");
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    let red = ColorRgba::from_u8(240, 30, 30, 255);
    let blue = ColorRgba::from_u8(30, 110, 250, 255);
    let green = ColorRgba::from_u8(40, 220, 90, 255);

    let primary_id = VariableId::new("color.primary").expect("id");
    let secondary_id = VariableId::new("color.secondary").expect("id");

    // Tx 1: Define two color Variables and bind layer-title text color to color.primary.
    let mut ext_v1 = BTreeMap::new();
    ext_v1.insert(
        "org.example.palette".to_string(),
        serde_json::json!({ "rev": 1 }),
    );
    let tx1 = Transaction::new(
        "Define color tokens and bind title",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: primary_id.clone(),
                    name: Some("Primary".to_string()),
                    value: VariableValue::Color(red),
                    ext: ext_v1.clone(),
                },
            },
            Command::DefineVariable {
                variable: Variable {
                    id: secondary_id.clone(),
                    name: Some("Secondary".to_string()),
                    value: VariableValue::Color(green),
                    ext: BTreeMap::new(),
                },
            },
            Command::BindLayerVariable {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(primary_id.clone()),
            },
        ],
    )
    .expect("tx1");

    let diff1 = engine
        .commit(tx1, "2026-12-15T15:01:00Z")
        .expect("commit tx1");
    assert_eq!(diff1.revision, 1);
    assert_eq!(diff1.kind, DiffKind::Commit);
    assert_eq!(resolved_title_color(engine.project()), red);

    let state_after_tx1 = engine.project().clone();

    // Tx 2: Update color.primary to blue and update its namespaced ext metadata.
    let mut ext_v2 = BTreeMap::new();
    ext_v2.insert(
        "org.example.palette".to_string(),
        serde_json::json!({ "rev": 2 }),
    );
    let tx2 = Transaction::single(
        "Update primary color token",
        Command::SetVariable {
            variable_id: primary_id.clone(),
            value: VariableValue::Color(blue),
            ext: Some(ext_v2.clone()),
        },
    )
    .expect("tx2");
    let diff2 = engine
        .commit(tx2, "2026-12-15T15:02:00Z")
        .expect("commit tx2");
    assert_eq!(diff2.revision, 2);
    assert_eq!(resolved_title_color(engine.project()), blue);
    assert_eq!(
        engine.project().variable("color.primary").expect("var").ext,
        ext_v2
    );

    // Tx 3: Rebind layer-title from color.primary to color.secondary (green).
    let tx3 = Transaction::single(
        "Rebind title to secondary color",
        Command::BindLayerVariable {
            composition_id: "comp-main".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            property: LayerProperty::TextColor,
            variable_id: Some(secondary_id.clone()),
        },
    )
    .expect("tx3");
    let diff3 = engine
        .commit(tx3, "2026-12-15T15:03:00Z")
        .expect("commit tx3");
    assert_eq!(diff3.revision, 3);
    assert_eq!(resolved_title_color(engine.project()), green);

    let state_after_tx3 = engine.project().clone();

    // Reload from disk across process boundary to verify persisted undo history.
    drop(engine);
    let mut reloaded = ProjectEngine::open(&project_dir).expect("reopen engine");
    assert_eq!(reloaded.project(), &state_after_tx3);
    assert_eq!(resolved_title_color(reloaded.project()), green);

    // Undo Tx 3 -> reverts binding back to color.primary (blue).
    let undo3 = reloaded.undo().expect("undo tx3");
    assert_eq!(undo3.kind, DiffKind::Undo);
    assert_eq!(resolved_title_color(reloaded.project()), blue);
    assert_eq!(
        reloaded.project().layer_binding(
            "comp-main",
            "page-1",
            "layer-title",
            LayerProperty::TextColor
        ),
        Some(&primary_id)
    );

    // Undo Tx 2 -> reverts color.primary value & ext back to red / rev 1.
    let undo2 = reloaded.undo().expect("undo tx2");
    assert_eq!(undo2.kind, DiffKind::Undo);
    assert_eq!(reloaded.project(), &state_after_tx1);
    assert_eq!(resolved_title_color(reloaded.project()), red);
    assert_eq!(
        reloaded
            .project()
            .variable("color.primary")
            .expect("var")
            .ext,
        ext_v1
    );

    // Undo Tx 1 -> reverts binding AND removes both variables cleanly (falls back to literal white).
    let undo1 = reloaded.undo().expect("undo tx1");
    assert_eq!(undo1.kind, DiffKind::Undo);
    assert!(reloaded.project().variables.is_empty());
    assert!(reloaded.project().variable_bindings.is_empty());
    assert_eq!(
        resolved_title_color(reloaded.project()),
        ColorRgba::from_u8(255, 255, 255, 255)
    );

    // Redo all three transactions -> reproduces exact state_after_tx3.
    let _ = reloaded.redo().expect("redo tx1");
    assert_eq!(resolved_title_color(reloaded.project()), red);
    let _ = reloaded.redo().expect("redo tx2");
    assert_eq!(resolved_title_color(reloaded.project()), blue);
    let _ = reloaded.redo().expect("redo tx3");
    assert_eq!(reloaded.project(), &state_after_tx3);
    assert_eq!(resolved_title_color(reloaded.project()), green);
}

#[test]
fn undefined_variable_or_type_mismatch_rolls_back_entire_transaction_atomically() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, seeded) = seed_text_project(&tmp, "atomic-rollback");
    let mut bus = CommandBus::new(seeded.clone()).expect("create bus");

    // Seed one String variable and one Color variable first.
    let color_id = VariableId::new("color.base").expect("id");
    let text_id = VariableId::new("copy.base").expect("id");
    let seed_tx = Transaction::new(
        "Seed base variables",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: color_id.clone(),
                    name: None,
                    value: VariableValue::Color(ColorRgba::from_u8(200, 50, 50, 255)),
                    ext: BTreeMap::new(),
                },
            },
            Command::DefineVariable {
                variable: Variable {
                    id: text_id.clone(),
                    name: None,
                    value: VariableValue::String("Hello".to_string()),
                    ext: BTreeMap::new(),
                },
            },
        ],
    )
    .expect("seed tx");
    let _ = bus.commit(seed_tx, "2026-12-15T15:01:00Z").expect("seed");

    let baseline_project = bus.project().clone();
    let baseline_rev = bus.revision();
    let baseline_undo_len = bus.undo_len();

    // Case 1: Multi-command Tx defines a valid new variable, then fails binding an undefined VariableId.
    let bad_undefined_tx = Transaction::new(
        "Define then bind undefined",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: VariableId::new("color.temp").expect("id"),
                    name: None,
                    value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
                    ext: BTreeMap::new(),
                },
            },
            Command::BindLayerVariable {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(VariableId::new("color.missing").expect("id")),
            },
        ],
    )
    .expect("bad undefined tx");
    let err1 = bus
        .commit(bad_undefined_tx, "2026-12-15T15:02:00Z")
        .expect_err("undefined VariableId must reject tx");
    assert!(matches!(
        err1,
        EngineError::NotFound {
            kind: "variable",
            ..
        }
    ));
    assert_eq!(bus.project(), &baseline_project);
    assert_eq!(bus.revision(), baseline_rev);
    assert_eq!(bus.undo_len(), baseline_undo_len);
    assert!(bus.project().variable("color.temp").is_none());

    // Case 2: Multi-command Tx updates color.base, then fails binding String var to TextColor.
    let bad_bind_type_tx = Transaction::new(
        "Update then bind wrong type",
        vec![
            Command::SetVariable {
                variable_id: color_id.clone(),
                value: VariableValue::Color(ColorRgba::from_u8(0, 255, 0, 255)),
                ext: None,
            },
            Command::BindLayerVariable {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(text_id.clone()),
            },
        ],
    )
    .expect("bad bind type tx");
    let err2 = bus
        .commit(bad_bind_type_tx, "2026-12-15T15:03:00Z")
        .expect_err("mismatched variable type in BindLayerVariable must reject tx");
    assert!(matches!(
        err2,
        EngineError::VariableTypeMismatch {
            expected: VariableType::Color,
            actual: VariableType::String,
            ..
        }
    ));
    assert_eq!(bus.project(), &baseline_project);
    assert_eq!(bus.revision(), baseline_rev);
    assert_eq!(bus.undo_len(), baseline_undo_len);

    // Case 3: SetVariable trying to mutate a Color variable into a Scalar variable rejects atomically.
    let bad_set_type_tx = Transaction::new(
        "Change variable type",
        vec![
            Command::RenamePage {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                name: "Should Not Persist".to_string(),
            },
            Command::SetVariable {
                variable_id: color_id.clone(),
                value: VariableValue::Scalar(42.0),
                ext: None,
            },
        ],
    )
    .expect("bad set type tx");
    let err3 = bus
        .commit(bad_set_type_tx, "2026-12-15T15:04:00Z")
        .expect_err("changing VariableType via SetVariable must fail atomically");
    assert!(matches!(
        err3,
        EngineError::VariableTypeMismatch {
            expected: VariableType::Color,
            actual: VariableType::Scalar,
            ..
        }
    ));
    assert_eq!(bus.project(), &baseline_project);
    assert_eq!(bus.revision(), baseline_rev);

    // Case 4: SetVariable on undefined VariableId fails atomically with zero disk mutation in ProjectEngine.
    let mut engine = ProjectEngine::open(&project_dir).expect("open persisted engine");
    let json_before = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");
    let bad_set_missing = Transaction::new(
        "Define then set missing",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: color_id,
                    name: None,
                    value: VariableValue::Color(ColorRgba::from_u8(10, 20, 30, 255)),
                    ext: BTreeMap::new(),
                },
            },
            Command::SetVariable {
                variable_id: VariableId::new("color.ghost").expect("id"),
                value: VariableValue::Color(ColorRgba::from_u8(1, 1, 1, 255)),
                ext: None,
            },
        ],
    )
    .expect("bad set missing");
    assert!(matches!(
        engine.commit(bad_set_missing, "2026-12-15T15:05:00Z"),
        Err(EngineError::NotFound {
            kind: "variable",
            ..
        })
    ));
    let json_after = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json after");
    assert_eq!(
        json_before, json_after,
        "failed variable transaction must leave zonda.json byte-identical"
    );
    assert_eq!(engine.revision(), 0);
}
