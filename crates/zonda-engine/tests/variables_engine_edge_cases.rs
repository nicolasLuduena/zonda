use std::collections::BTreeMap;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, LayerProperty, MediaKind,
    MediaStorage, Page, Project, SmartMedia, TextAlignment, TextStyle, Transform2D, Variable,
    VariableId, VariableValue, init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine, SnapshotKind};
use zonda_proto::{Command, Transaction};

fn sample_project_with_text_and_image() -> Project {
    let mut project = Project::new("Engine Var Edge", "2026-12-15T15:00:00Z").expect("new");
    project.media.insert(
        "img-1".to_string(),
        SmartMedia {
            id: "img-1".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/img-1.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 512,
            width: 64,
            height: 64,
            duration: None,
        },
    );
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Comp 1".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 200,
                    height: 100,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![
                        Layer {
                            id: "layer-img".to_string(),
                            name: "Image".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 50.0,
                                y: 50.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "img-1".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-txt".to_string(),
                            name: "Text".to_string(),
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
                                text: "Hello".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 24.0,
                                    font_weight: 400,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: None,
                                },
                            },
                        },
                    ],
                }],
            },
        },
    );
    project
}

#[test]
fn engine_rejects_duplicate_variable_locked_layer_unsupported_target_and_out_of_range_bound_scalar()
{
    let mut bus = CommandBus::new(sample_project_with_text_and_image()).expect("bus");
    let color_id = VariableId::new("color.a").expect("id");
    let opacity_id = VariableId::new("scalar.opacity").expect("id");

    let mut initial_ext = BTreeMap::new();
    initial_ext.insert("org.example.src".to_string(), serde_json::json!("v1"));

    let setup = Transaction::new(
        "Define variables and bind opacity",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: color_id.clone(),
                    name: Some("Color A".to_string()),
                    value: VariableValue::Color(ColorRgba::from_u8(200, 10, 10, 255)),
                    ext: initial_ext.clone(),
                },
            },
            Command::DefineVariable {
                variable: Variable {
                    id: opacity_id.clone(),
                    name: None,
                    value: VariableValue::Scalar(0.8),
                    ext: BTreeMap::new(),
                },
            },
            Command::BindLayerVariable {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-img".to_string(),
                property: LayerProperty::Opacity,
                variable_id: Some(opacity_id.clone()),
            },
        ],
    )
    .expect("setup tx");
    let _ = bus.commit(setup, "2026-12-15T15:01:00Z").expect("commit");
    let baseline = bus.project().clone();

    // 1. Duplicate DefineVariable fails cleanly.
    let dup_tx = Transaction::single(
        "Duplicate var",
        Command::DefineVariable {
            variable: Variable {
                id: color_id.clone(),
                name: None,
                value: VariableValue::Color(ColorRgba::from_u8(0, 0, 0, 255)),
                ext: BTreeMap::new(),
            },
        },
    )
    .expect("dup");
    assert!(matches!(
        bus.commit(dup_tx, "2026-12-15T15:02:00Z"),
        Err(EngineError::DuplicateId {
            kind: "variable",
            ..
        })
    ));
    assert_eq!(bus.project(), &baseline);

    // 2. Binding TextColor onto an Image layer fails cleanly.
    let wrong_layer_tx = Transaction::single(
        "Bind TextColor to Image",
        Command::BindLayerVariable {
            composition_id: "comp-1".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-img".to_string(),
            property: LayerProperty::TextColor,
            variable_id: Some(color_id.clone()),
        },
    )
    .expect("wrong layer");
    assert!(bus.commit(wrong_layer_tx, "2026-12-15T15:03:00Z").is_err());
    assert_eq!(bus.project(), &baseline);

    // 3. Updating a bound Opacity scalar to an out-of-range value (1.5) fails atomically.
    let bad_scalar_tx = Transaction::single(
        "Set opacity > 1.0",
        Command::SetVariable {
            variable_id: opacity_id,
            value: VariableValue::Scalar(1.5),
            ext: None,
        },
    )
    .expect("bad scalar");
    assert!(bus.commit(bad_scalar_tx, "2026-12-15T15:04:00Z").is_err());
    assert_eq!(bus.project(), &baseline);

    // 4. SetVariable with ext: None preserves existing ext across commit/undo/redo.
    let preserve_ext_tx = Transaction::single(
        "Update color keeping ext",
        Command::SetVariable {
            variable_id: color_id.clone(),
            value: VariableValue::Color(ColorRgba::from_u8(10, 200, 10, 255)),
            ext: None,
        },
    )
    .expect("preserve ext");
    let _ = bus
        .commit(preserve_ext_tx, "2026-12-15T15:05:00Z")
        .expect("commit");
    assert_eq!(bus.project().variable("color.a").expect("v").ext, initial_ext);
    let _ = bus.undo().expect("undo");
    assert_eq!(bus.project(), &baseline);

    // 5. Locked layer refuses BindLayerVariable.
    let lock_tx = Transaction::single(
        "Lock text layer",
        Command::SetLayerLock {
            composition_id: "comp-1".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-txt".to_string(),
            locked: true,
        },
    )
    .expect("lock");
    let _ = bus.commit(lock_tx, "2026-12-15T15:06:00Z").expect("lock");
    let bind_locked = Transaction::single(
        "Bind locked layer",
        Command::BindLayerVariable {
            composition_id: "comp-1".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-txt".to_string(),
            property: LayerProperty::TextColor,
            variable_id: Some(color_id),
        },
    )
    .expect("bind locked");
    assert!(matches!(
        bus.commit(bind_locked, "2026-12-15T15:07:00Z"),
        Err(EngineError::LayerLocked { .. })
    ));
}

#[test]
fn time_travel_snapshot_captures_and_restores_variables_and_bindings_undoably() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path().join("snapshot-vars");
    let (canonical, _) = init_project_in_dir(&dir, "Snap Vars", "2026-12-15T15:00:00Z")
        .expect("init");
    let seeded = sample_project_with_text_and_image();
    save_project_dir(&canonical, &seeded).expect("save seeded");

    let mut engine = ProjectEngine::open(&canonical).expect("open");
    let color_id = VariableId::new("color.hero").expect("id");
    let tx1 = Transaction::new(
        "Define and bind red",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: color_id.clone(),
                    name: Some("Hero".to_string()),
                    value: VariableValue::Color(ColorRgba::from_u8(240, 20, 20, 255)),
                    ext: BTreeMap::new(),
                },
            },
            Command::BindLayerVariable {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-txt".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(color_id.clone()),
            },
        ],
    )
    .expect("tx1");
    let _ = engine.commit(tx1, "2026-12-15T15:01:00Z").expect("commit");
    let snap = engine
        .create_snapshot("Red Hero", SnapshotKind::Named, "2026-12-15T15:02:00Z")
        .expect("snapshot");

    // Change token to blue and unbind layer.
    let tx2 = Transaction::new(
        "Change to blue and unbind",
        vec![
            Command::SetVariable {
                variable_id: color_id.clone(),
                value: VariableValue::Color(ColorRgba::from_u8(20, 20, 240, 255)),
                ext: None,
            },
            Command::BindLayerVariable {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-txt".to_string(),
                property: LayerProperty::TextColor,
                variable_id: None,
            },
        ],
    )
    .expect("tx2");
    let _ = engine.commit(tx2, "2026-12-15T15:03:00Z").expect("commit2");
    assert!(engine.project().variable_bindings.is_empty());

    // Restore snapshot -> red variable and binding are back; undo restores blue/unbound.
    let _ = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore");
    assert_eq!(
        engine
            .project()
            .layer_binding("comp-1", "page-1", "layer-txt", LayerProperty::TextColor),
        Some(&color_id)
    );
    assert_eq!(
        engine.project().variable("color.hero").expect("v").value,
        VariableValue::Color(ColorRgba::from_u8(240, 20, 20, 255))
    );

    let _ = engine.undo().expect("undo restore");
    assert!(engine.project().variable_bindings.is_empty());
    assert_eq!(
        engine.project().variable("color.hero").expect("v").value,
        VariableValue::Color(ColorRgba::from_u8(20, 20, 240, 255))
    );
}
