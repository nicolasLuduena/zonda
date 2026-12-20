use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat,
    GradientStop, Layer, LayerKind, LayerProperty, PROJECT_FILE_NAME, Page, Project, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment, TextStyle, TimedShapeLayer, Timeline,
    Transform2D, Variable, VariableId, VariableValue, eval, eval_static_composition,
    init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine};
use zonda_proto::{Command, DiffKind, ShapeStrokeUpdate, Transaction, VariableBindingUpdate};
use zonda_time::{FrameRate, Ticks};

fn seed_static_and_timed_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "B1 Shape Engine Studio", "2026-12-20T11:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 400,
                    height: 300,
                    background: ColorRgba::from_u8(19, 17, 18, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Title".to_string(),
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
                            text: "Shapes".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 28.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(300.0),
                            },
                        },
                    }],
                }],
            },
        },
    );

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 400,
                    height: 300,
                    background: ColorRgba::from_u8(10, 12, 16, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(3).expect("3s"),
                    tracks: Vec::new(),
                },
            },
        },
    );

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Poster PNG".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 400,
            height: 300,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

#[test]
fn shape_commands_and_variable_bindings_commit_undo_redo_atomically_across_restarts() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, initial_project) = seed_static_and_timed_project(&tmp, "shape-undo-redo");
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    let accent_id = VariableId::new("color.accent").expect("var id");
    let border_id = VariableId::new("color.border").expect("var id");
    let amber = ColorRgba::from_u8(231, 164, 59, 255);
    let teal = ColorRgba::from_u8(140, 184, 197, 255);

    // Tx 1: Add static rounded-rect Shape layer + define color variables + bind fill & stroke.
    let tx1 = Transaction::new(
        "Add rounded card and bind color variables",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: accent_id.clone(),
                    name: Some("Accent".to_string()),
                    value: VariableValue::Color(amber),
                    ext: BTreeMap::new(),
                },
            },
            Command::DefineVariable {
                variable: Variable {
                    id: border_id.clone(),
                    name: Some("Border".to_string()),
                    value: VariableValue::Color(teal),
                    ext: BTreeMap::new(),
                },
            },
            Command::AddShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                name: "Hero Card".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 200.0,
                    y: 160.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 220.0,
                        height: 110.0,
                        corner_radius: 12.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(50, 50, 50, 255)),
                    stroke: Some(ShapeStroke {
                        color: ColorRgba::from_u8(80, 80, 80, 255),
                        width: 2.0,
                    }),
                },
                index: Some(0),
            },
            Command::BindLayerVariable {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                property: LayerProperty::ShapeFillColor,
                variable_id: Some(accent_id.clone()),
            },
            Command::BindLayerVariable {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                property: LayerProperty::ShapeStrokeColor,
                variable_id: Some(border_id.clone()),
            },
        ],
    )
    .expect("tx1");

    let diff1 = engine.commit(tx1, "2026-12-20T11:01:00Z").expect("commit tx1");
    assert_eq!(diff1.revision, 1);
    assert_eq!(diff1.kind, DiffKind::Commit);

    let scene1 = eval_static_composition(engine.project(), "comp-static").expect("eval scene1");
    match &scene1.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "shape-card");
            assert_eq!(s.shape.fill, ShapeFill::Solid(amber));
            assert_eq!(
                s.shape.stroke,
                Some(ShapeStroke {
                    color: teal,
                    width: 2.0,
                })
            );
        }
        other => panic!("expected Shape at index 0, got {other:?}"),
    }
    let state_after_tx1 = engine.project().clone();

    // Tx 2: UpdateShapeLayer (unbind fill, switch to LinearGradient, update corner_radius, clear stroke).
    let gradient_fill = ShapeFill::LinearGradient {
        angle_deg: 30.0,
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: amber,
            },
            GradientStop {
                offset: 1.0,
                color: teal,
            },
        ],
    };
    let tx2 = Transaction::new(
        "Restyle card with gradient and larger radius",
        vec![
            Command::BindLayerVariable {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                property: LayerProperty::ShapeFillColor,
                variable_id: None,
            },
            Command::BindLayerVariable {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                property: LayerProperty::ShapeStrokeColor,
                variable_id: None,
            },
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-card".to_string(),
                geometry: None,
                fill: Some(gradient_fill.clone()),
                stroke: Some(ShapeStrokeUpdate::Clear),
                corner_radius: Some(24.0),
            },
        ],
    )
    .expect("tx2");
    let diff2 = engine.commit(tx2, "2026-12-20T11:02:00Z").expect("commit tx2");
    assert_eq!(diff2.revision, 2);

    let scene2 = eval_static_composition(engine.project(), "comp-static").expect("eval scene2");
    match &scene2.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.shape.fill, gradient_fill);
            assert_eq!(s.shape.stroke, None);
            assert_eq!(
                s.shape.geometry,
                ShapeGeometry::Rect {
                    width: 220.0,
                    height: 110.0,
                    corner_radius: 24.0,
                }
            );
        }
        other => panic!("expected updated Shape, got {other:?}"),
    }
    let state_after_tx2 = engine.project().clone();

    // Tx 3: AddTimedShape on comp-timed, then Tx 4: UpdateTimedShape (set stroke & bind fill_variable).
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let tx3 = Transaction::single(
        "Add timed badge shape",
        Command::AddTimedShape {
            composition_id: "comp-timed".to_string(),
            shape_layer: TimedShapeLayer {
                id: "tshape-pill".to_string(),
                name: "Timed Pill".to_string(),
                timeline_in: Ticks::ZERO,
                duration: one_sec,
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 200.0,
                    y: 240.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 160.0,
                        height: 44.0,
                        corner_radius: 8.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(20, 20, 20, 255)),
                    stroke: None,
                },
                fill_variable: None,
                stroke_variable: None,
            },
            index: None,
        },
    )
    .expect("tx3");
    let diff3 = engine.commit(tx3, "2026-12-20T11:03:00Z").expect("commit tx3");
    assert_eq!(diff3.revision, 3);
    assert_eq!(engine.project().timed_shapes("comp-timed").len(), 1);
    let state_after_tx3 = engine.project().clone();

    let tx4 = Transaction::single(
        "Update timed pill radius, stroke, and variable binding",
        Command::UpdateTimedShape {
            composition_id: "comp-timed".to_string(),
            shape_id: "tshape-pill".to_string(),
            name: Some("Branded Pill".to_string()),
            timeline_in: None,
            duration: Some(Ticks::from_seconds(2).expect("2s")),
            visible: None,
            opacity: Some(0.85),
            transform: None,
            geometry: None,
            fill: None,
            stroke: Some(ShapeStrokeUpdate::Set {
                stroke: ShapeStroke {
                    color: teal,
                    width: 3.0,
                },
            }),
            corner_radius: Some(22.0),
            fill_variable: Some(VariableBindingUpdate::Set {
                variable_id: accent_id.clone(),
            }),
            stroke_variable: None,
        },
    )
    .expect("tx4");
    let diff4 = engine.commit(tx4, "2026-12-20T11:04:00Z").expect("commit tx4");
    assert_eq!(diff4.revision, 4);

    let timed_frame = eval(engine.project(), "comp-timed", one_sec).expect("eval timed at 1s");
    assert_eq!(timed_frame.layers.len(), 1);
    match &timed_frame.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "tshape-pill");
            assert_eq!(s.shape.fill, ShapeFill::Solid(amber));
            assert_eq!(
                s.shape.stroke,
                Some(ShapeStroke {
                    color: teal,
                    width: 3.0,
                })
            );
            assert_eq!(s.opacity, 0.85);
        }
        other => panic!("expected updated timed Shape, got {other:?}"),
    }
    let state_after_tx4 = engine.project().clone();

    // Tx 5: RemoveTimedShape.
    let tx5 = Transaction::single(
        "Remove timed pill",
        Command::RemoveTimedShape {
            composition_id: "comp-timed".to_string(),
            shape_id: "tshape-pill".to_string(),
        },
    )
    .expect("tx5");
    let diff5 = engine.commit(tx5, "2026-12-20T11:05:00Z").expect("commit tx5");
    assert_eq!(diff5.revision, 5);
    assert!(engine.project().timed_shapes("comp-timed").is_empty());
    let state_after_tx5 = engine.project().clone();

    // Restart ProjectEngine from disk and verify deterministic full undo & redo chain.
    drop(engine);
    let mut reopened = ProjectEngine::open(&project_dir).expect("reopen engine");
    assert_eq!(reopened.project(), &state_after_tx5);

    let _ = reopened.undo().expect("undo tx5");
    assert_eq!(reopened.project(), &state_after_tx4);
    let _ = reopened.undo().expect("undo tx4");
    assert_eq!(reopened.project(), &state_after_tx3);
    let _ = reopened.undo().expect("undo tx3");
    assert_eq!(reopened.project(), &state_after_tx2);
    let _ = reopened.undo().expect("undo tx2");
    assert_eq!(reopened.project(), &state_after_tx1);
    let _ = reopened.undo().expect("undo tx1");
    assert_eq!(reopened.project().compositions, initial_project.compositions);
    assert!(reopened.project().variables.is_empty());
    assert!(reopened.project().variable_bindings.is_empty());
    assert!(reopened.project().timed_shapes.is_empty());

    for _ in 0..5 {
        let _ = reopened.redo().expect("redo step");
    }
    assert_eq!(reopened.project(), &state_after_tx5);
}

#[test]
fn time_travel_snapshots_roundtrip_static_and_timed_shape_layers() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = seed_static_and_timed_project(&tmp, "shape-snapshots");
    let doc_path = project_dir.join(PROJECT_FILE_NAME);
    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");

    let seed_tx = Transaction::new(
        "Seed static and timed shapes",
        vec![
            Command::AddShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-ellipse".to_string(),
                name: "Hero Circle".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 200.0,
                    y: 150.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Ellipse {
                        width: 120.0,
                        height: 120.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(231, 164, 59, 255)),
                    stroke: Some(ShapeStroke {
                        color: ColorRgba::from_u8(255, 255, 255, 255),
                        width: 4.0,
                    }),
                },
                index: None,
            },
            Command::AddTimedShape {
                composition_id: "comp-timed".to_string(),
                shape_layer: TimedShapeLayer {
                    id: "tshape-line".to_string(),
                    name: "Timed Divider".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 200.0,
                        y: 260.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    shape: ShapeLayer {
                        geometry: ShapeGeometry::Line { x2: 180.0, y2: 0.0 },
                        fill: ShapeFill::None,
                        stroke: Some(ShapeStroke {
                            color: ColorRgba::from_u8(140, 184, 197, 255),
                            width: 3.0,
                        }),
                    },
                    fill_variable: None,
                    stroke_variable: None,
                },
                index: None,
            },
        ],
    )
    .expect("seed tx");
    let _ = engine
        .commit(seed_tx, "2026-12-20T11:10:00Z")
        .expect("commit seed");

    let snap_project = engine.project().clone();
    let snap_bytes = fs::read(&doc_path).expect("read snapshot zonda.json");
    let snap = engine
        .create_named_snapshot("Shapes V1", "2026-12-20T11:11:00Z")
        .expect("create snapshot");

    // Mutate both shapes.
    let mutate_tx = Transaction::new(
        "Mutate shapes",
        vec![
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-ellipse".to_string(),
                geometry: Some(ShapeGeometry::Rect {
                    width: 80.0,
                    height: 80.0,
                    corner_radius: 10.0,
                }),
                fill: Some(ShapeFill::Solid(ColorRgba::from_u8(50, 90, 200, 255))),
                stroke: Some(ShapeStrokeUpdate::Clear),
                corner_radius: None,
            },
            Command::RemoveTimedShape {
                composition_id: "comp-timed".to_string(),
                shape_id: "tshape-line".to_string(),
            },
        ],
    )
    .expect("mutate tx");
    let _ = engine
        .commit(mutate_tx, "2026-12-20T11:12:00Z")
        .expect("commit mutate");
    let mutated_project = engine.project().clone();
    assert_ne!(mutated_project, snap_project);

    // Restore snapshot -> exact project & zonda.json bytes match Shapes V1.
    let _ = engine
        .restore_snapshot(&snap.snapshot_id)
        .expect("restore snapshot");
    assert_eq!(engine.project(), &snap_project);
    assert_eq!(fs::read(&doc_path).expect("read restored"), snap_bytes);

    // Undo restore -> returns to mutated state; redo -> returns to Shapes V1.
    let _ = engine.undo().expect("undo restore");
    assert_eq!(engine.project(), &mutated_project);
    let _ = engine.redo().expect("redo restore");
    assert_eq!(engine.project(), &snap_project);
}

#[test]
fn adversarial_invalid_shape_commands_roll_back_entire_transaction_atomically() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, seeded) = seed_static_and_timed_project(&tmp, "shape-atomic-rollback");
    let mut bus = CommandBus::new(seeded).expect("create bus");

    // Seed one unlocked ellipse and one locked rect.
    let setup_tx = Transaction::new(
        "Seed ellipse and locked rect",
        vec![
            Command::AddShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-ellipse".to_string(),
                name: "Unlocked Ellipse".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Ellipse {
                        width: 100.0,
                        height: 60.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(200, 100, 50, 255)),
                    stroke: None,
                },
                index: None,
            },
            Command::AddShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-locked".to_string(),
                name: "Locked Rect".to_string(),
                visible: true,
                locked: true,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 100.0,
                        height: 60.0,
                        corner_radius: 4.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(100, 100, 100, 255)),
                    stroke: None,
                },
                index: None,
            },
        ],
    )
    .expect("setup tx");
    let _ = bus.commit(setup_tx, "2026-12-20T11:20:00Z").expect("setup");

    let baseline = bus.project().clone();
    let baseline_rev = bus.revision();

    // 1. Multi-command tx mutates title, then tries to update a locked Shape -> rolls back atomically.
    let locked_tx = Transaction::new(
        "Rename then update locked shape",
        vec![
            Command::SetProjectTitle {
                title: "Should Roll Back".to_string(),
            },
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-locked".to_string(),
                geometry: None,
                fill: Some(ShapeFill::Solid(ColorRgba::from_u8(255, 0, 0, 255))),
                stroke: None,
                corner_radius: None,
            },
        ],
    )
    .expect("locked tx");
    assert!(matches!(
        bus.commit(locked_tx, "2026-12-20T11:21:00Z"),
        Err(EngineError::LayerLocked { ref layer_id }) if layer_id == "shape-locked"
    ));
    assert_eq!(bus.project(), &baseline);
    assert_eq!(bus.revision(), baseline_rev);

    // 2. Setting corner_radius on an Ellipse layer rejects atomically.
    let bad_radius_tx = Transaction::new(
        "Rename then set corner_radius on ellipse",
        vec![
            Command::SetProjectTitle {
                title: "Should Roll Back 2".to_string(),
            },
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-ellipse".to_string(),
                geometry: None,
                fill: None,
                stroke: None,
                corner_radius: Some(12.0),
            },
        ],
    )
    .expect("bad radius tx");
    assert!(bus.commit(bad_radius_tx, "2026-12-20T11:22:00Z").is_err());
    assert_eq!(bus.project(), &baseline);
    assert_eq!(bus.revision(), baseline_rev);

    // 3. UpdateShapeLayer targeting a Text layer rejects atomically.
    let wrong_kind_tx = Transaction::new(
        "UpdateShapeLayer on text layer",
        vec![
            Command::SetProjectTitle {
                title: "Should Roll Back 3".to_string(),
            },
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                geometry: None,
                fill: Some(ShapeFill::None),
                stroke: None,
                corner_radius: None,
            },
        ],
    )
    .expect("wrong kind tx");
    assert!(bus.commit(wrong_kind_tx, "2026-12-20T11:23:00Z").is_err());
    assert_eq!(bus.project(), &baseline);
    assert_eq!(bus.revision(), baseline_rev);

    // 4. Duplicate Shape layer ID fails with DuplicateId.
    let dup_tx = Transaction::single(
        "Duplicate shape id",
        Command::AddShapeLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "shape-ellipse".to_string(),
            name: "Dup".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D::identity(),
            shape: ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 20.0,
                    height: 20.0,
                    corner_radius: 0.0,
                },
                fill: ShapeFill::None,
                stroke: None,
            },
            index: None,
        },
    )
    .expect("dup tx");
    assert!(matches!(
        bus.commit(dup_tx, "2026-12-20T11:24:00Z"),
        Err(EngineError::DuplicateId { .. })
    ));
    assert_eq!(bus.project(), &baseline);

    // 5. Protocol-level static validation rejects NaN/negative Shape commands before construction.
    assert!(
        Transaction::single(
            "NaN rect",
            Command::AddShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-nan".to_string(),
                name: "Bad".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: f32::NAN,
                        height: 20.0,
                        corner_radius: 0.0,
                    },
                    fill: ShapeFill::None,
                    stroke: None,
                },
                index: None,
            },
        )
        .is_err()
    );
    assert!(
        Transaction::single(
            "Negative stroke width",
            Command::UpdateShapeLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "shape-ellipse".to_string(),
                geometry: None,
                fill: None,
                stroke: Some(ShapeStrokeUpdate::Set {
                    stroke: ShapeStroke {
                        color: ColorRgba::from_u8(255, 255, 255, 255),
                        width: -3.0,
                    },
                }),
                corner_radius: None,
            },
        )
        .is_err()
    );

    // 6. Persisted ProjectEngine leaves zonda.json byte-identical on rejected AddTimedShape.
    let mut engine = ProjectEngine::open(&project_dir).expect("open persisted engine");
    let before_bytes = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");
    let bad_timed = Transaction::single(
        "Timed shape exceeding timeline duration",
        Command::AddTimedShape {
            composition_id: "comp-timed".to_string(),
            shape_layer: TimedShapeLayer {
                id: "ts-overflow".to_string(),
                name: "Overflow".to_string(),
                timeline_in: Ticks::from_seconds(2).expect("2s"),
                duration: Ticks::from_seconds(2).expect("2s"), // ends at 4s > 3s timeline
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 40.0,
                        height: 40.0,
                        corner_radius: 0.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                    stroke: None,
                },
                fill_variable: None,
                stroke_variable: None,
            },
            index: None,
        },
    )
    .expect("syntactically valid timed shape");
    assert!(engine.commit(bad_timed, "2026-12-20T11:25:00Z").is_err());
    assert_eq!(
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read after"),
        before_bytes
    );
}
