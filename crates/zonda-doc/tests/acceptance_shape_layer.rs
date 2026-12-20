use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, DocError, EvaluatedLayer, ExportFormat,
    GradientStop, Layer, LayerKind, LayerProperty, LayerVariableBinding, MAX_GRADIENT_STOPS,
    MAX_SHAPE_DIMENSION, MAX_SHAPE_STROKE_WIDTH, Page, Project, ShapeFill, ShapeGeometry,
    ShapeLayer, ShapeStroke, TextAlignment, TextStyle, TimedShapeLayer, Timeline, Transform2D,
    Variable, VariableId, VariableType, VariableValue, eval, eval_deliverable,
    eval_static_composition, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_time::{FrameRate, Ticks};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .to_path_buf()
}

fn make_rounded_card(fill: ShapeFill, stroke: Option<ShapeStroke>) -> ShapeLayer {
    ShapeLayer {
        geometry: ShapeGeometry::Rect {
            width: 240.0,
            height: 120.0,
            corner_radius: 16.0,
        },
        fill,
        stroke,
    }
}

fn make_gradient_ellipse() -> ShapeLayer {
    ShapeLayer {
        geometry: ShapeGeometry::Ellipse {
            width: 140.0,
            height: 90.0,
        },
        fill: ShapeFill::LinearGradient {
            angle_deg: 45.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: ColorRgba::from_u8(231, 164, 59, 255),
                },
                GradientStop {
                    offset: 0.5,
                    color: ColorRgba::from_u8(216, 131, 148, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: ColorRgba::from_u8(140, 184, 197, 255),
                },
            ],
        },
        stroke: Some(ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 220),
            width: 2.5,
        }),
    }
}

fn make_divider_line() -> ShapeLayer {
    ShapeLayer {
        geometry: ShapeGeometry::Line {
            x2: 200.0,
            y2: 40.0,
        },
        fill: ShapeFill::None,
        stroke: Some(ShapeStroke {
            color: ColorRgba::from_u8(240, 240, 245, 255),
            width: 4.0,
        }),
    }
}

fn seed_static_shape_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Shape Layers Studio", "2026-12-20T10:00:00Z")
            .expect("init project");

    let literal_fill = ColorRgba::from_u8(40, 44, 52, 255);
    let literal_stroke = ColorRgba::from_u8(180, 180, 190, 255);

    project.compositions.insert(
        "comp-shapes".to_string(),
        Composition {
            id: "comp-shapes".to_string(),
            name: "Shape Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 480,
                    height: 320,
                    background: ColorRgba::from_u8(19, 17, 18, 255),
                    layers: vec![
                        Layer {
                            id: "shape-card".to_string(),
                            name: "Rounded Card".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 240.0,
                                y: 160.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(make_rounded_card(
                                ShapeFill::Solid(literal_fill),
                                Some(ShapeStroke {
                                    color: literal_stroke,
                                    width: 3.0,
                                }),
                            )),
                        },
                        Layer {
                            id: "layer-title".to_string(),
                            name: "Card Heading".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 240.0,
                                y: 140.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Zonda Shapes".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 24.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(200.0),
                                },
                            },
                        },
                        Layer {
                            id: "shape-ellipse".to_string(),
                            name: "Gradient Badge".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 360.0,
                                y: 90.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 12.0,
                            },
                            content: LayerKind::Shape(make_gradient_ellipse()),
                        },
                        Layer {
                            id: "shape-line".to_string(),
                            name: "Accent Divider".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 240.0,
                                y: 240.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: -5.0,
                            },
                            content: LayerKind::Shape(make_divider_line()),
                        },
                        Layer {
                            id: "shape-hidden".to_string(),
                            name: "Hidden Guide Rect".to_string(),
                            visible: false,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Rect {
                                    width: 50.0,
                                    height: 50.0,
                                    corner_radius: 0.0,
                                },
                                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 0, 0, 255)),
                                stroke: None,
                            }),
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-shapes".to_string(),
        Deliverable {
            id: "deliv-shapes".to_string(),
            name: "Shapes PNG".to_string(),
            composition_id: "comp-shapes".to_string(),
            format: ExportFormat::Png,
            width: 480,
            height: 320,
            copy_docs: Vec::new(),
        },
    );

    (canonical_dir, project)
}

#[test]
fn static_shape_layers_roundtrip_and_eval_resolves_variable_bindings() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) = seed_static_shape_project(&tmp, "static-shapes-rt");

    let fill_var_id = VariableId::new("color.surface_card").expect("valid var id");
    let stroke_var_id = VariableId::new("color.accent_border").expect("valid var id");
    let opacity_var_id = VariableId::new("opacity.card").expect("valid var id");

    let bound_fill = ColorRgba::from_u8(231, 164, 59, 255);
    let bound_stroke = ColorRgba::from_u8(140, 184, 197, 255);

    project.variables.insert(
        fill_var_id.clone(),
        Variable {
            id: fill_var_id.clone(),
            name: Some("Card Fill".to_string()),
            value: VariableValue::Color(bound_fill),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        stroke_var_id.clone(),
        Variable {
            id: stroke_var_id.clone(),
            name: Some("Card Border".to_string()),
            value: VariableValue::Color(bound_stroke),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        opacity_var_id.clone(),
        Variable {
            id: opacity_var_id.clone(),
            name: Some("Card Opacity".to_string()),
            value: VariableValue::Scalar(0.75),
            ext: BTreeMap::new(),
        },
    );

    project.set_layer_binding(
        "comp-shapes".to_string(),
        "page-1".to_string(),
        "shape-card".to_string(),
        LayerProperty::ShapeFillColor,
        Some(fill_var_id.clone()),
    );
    project.set_layer_binding(
        "comp-shapes".to_string(),
        "page-1".to_string(),
        "shape-card".to_string(),
        LayerProperty::ShapeStrokeColor,
        Some(stroke_var_id.clone()),
    );
    project.set_layer_binding(
        "comp-shapes".to_string(),
        "page-1".to_string(),
        "shape-card".to_string(),
        LayerProperty::Opacity,
        Some(opacity_var_id.clone()),
    );

    // Deterministic save -> reload -> re-save is byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let first_bytes = fs::read(&saved_path).expect("read first zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave unmodified");
    let second_bytes = fs::read(&saved_path).expect("read second zonda.json");
    assert_eq!(first_bytes, second_bytes);

    // Pure evaluation at t = 0 preserves painter's order, omits hidden shapes, and resolves Variables.
    let scene = eval_deliverable(&reloaded, "deliv-shapes").expect("eval deliverable");
    let comp_scene = eval_static_composition(&reloaded, "comp-shapes").expect("eval static comp");
    let frame = eval(&reloaded, "comp-shapes", Ticks::ZERO).expect("eval at t=0");
    assert_eq!(scene, comp_scene);
    assert_eq!(frame.layers, scene.layers);
    assert_eq!(scene.layers.len(), 4, "hidden shape layer must be excluded");

    match &scene.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "shape-card");
            assert_eq!(
                s.shape.geometry,
                ShapeGeometry::Rect {
                    width: 240.0,
                    height: 120.0,
                    corner_radius: 16.0,
                }
            );
            assert_eq!(
                s.shape.fill,
                ShapeFill::Solid(bound_fill),
                "ShapeFillColor Variable binding must resolve in pure eval"
            );
            assert_eq!(
                s.shape.stroke,
                Some(ShapeStroke {
                    color: bound_stroke,
                    width: 3.0,
                }),
                "ShapeStrokeColor Variable binding must resolve in pure eval"
            );
            assert_eq!(s.opacity, 0.75);
        }
        other => panic!("expected layer 0 to be EvaluatedLayer::Shape, got {other:?}"),
    }

    assert!(
        matches!(&scene.layers[1], EvaluatedLayer::Text(t) if t.layer_id == "layer-title"),
        "interleaved Text layer must preserve painter's order"
    );

    match &scene.layers[2] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "shape-ellipse");
            assert!(matches!(
                s.shape.geometry,
                ShapeGeometry::Ellipse {
                    width: 140.0,
                    height: 90.0
                }
            ));
            assert!(matches!(
                &s.shape.fill,
                ShapeFill::LinearGradient { angle_deg, stops }
                    if (*angle_deg - 45.0).abs() < 1e-5 && stops.len() == 3
            ));
            assert_eq!(s.transform.rotation_deg, 12.0);
        }
        other => panic!("expected layer 2 to be Ellipse Shape, got {other:?}"),
    }

    match &scene.layers[3] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "shape-line");
            assert_eq!(
                s.shape.geometry,
                ShapeGeometry::Line {
                    x2: 200.0,
                    y2: 40.0
                }
            );
            assert_eq!(s.shape.fill, ShapeFill::None);
            assert!(s.shape.stroke.is_some());
        }
        other => panic!("expected layer 3 to be Line Shape, got {other:?}"),
    }

    // Unbinding reverts to literal colors deterministically.
    let mut unbound = reloaded;
    unbound.set_layer_binding(
        "comp-shapes".to_string(),
        "page-1".to_string(),
        "shape-card".to_string(),
        LayerProperty::ShapeFillColor,
        None,
    );
    let unbound_scene = eval_static_composition(&unbound, "comp-shapes").expect("eval unbound");
    match &unbound_scene.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(
                s.shape.fill,
                ShapeFill::Solid(ColorRgba::from_u8(40, 44, 52, 255))
            );
        }
        other => panic!("expected Shape after unbind, got {other:?}"),
    }
}

#[test]
fn timed_shape_layers_roundtrip_and_eval_at_exact_ticks_with_variable_bindings() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("timed-shapes-rt");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Timed Shapes Studio", "2026-12-20T10:05:00Z")
            .expect("init project");

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let two_sec = Ticks::from_seconds(2).expect("2s");

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Motion Overlay".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 640,
                    height: 360,
                    background: ColorRgba::from_u8(12, 14, 20, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_sec,
                    tracks: Vec::new(),
                },
            },
        },
    );

    let brand_fill_id = VariableId::new("color.timed_fill").expect("var id");
    let brand_stroke_id = VariableId::new("color.timed_stroke").expect("var id");
    let resolved_fill = ColorRgba::from_u8(52, 211, 153, 255);
    let resolved_stroke = ColorRgba::from_u8(250, 204, 21, 255);

    project.variables.insert(
        brand_fill_id.clone(),
        Variable {
            id: brand_fill_id.clone(),
            name: Some("Timed Fill".to_string()),
            value: VariableValue::Color(resolved_fill),
            ext: BTreeMap::new(),
        },
    );
    project.variables.insert(
        brand_stroke_id.clone(),
        Variable {
            id: brand_stroke_id.clone(),
            name: Some("Timed Stroke".to_string()),
            value: VariableValue::Color(resolved_stroke),
            ext: BTreeMap::new(),
        },
    );

    // Lower-third card active in [0, 1s) with Variable-bound fill and stroke.
    project
        .add_timed_shape(
            "comp-timed",
            TimedShapeLayer {
                id: "tshape-banner".to_string(),
                name: "Lower Third Card".to_string(),
                timeline_in: Ticks::ZERO,
                duration: one_sec,
                visible: true,
                locked: false,
                opacity: 0.95,
                transform: Transform2D {
                    x: 320.0,
                    y: 290.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: make_rounded_card(
                    ShapeFill::Solid(ColorRgba::from_u8(10, 10, 10, 255)),
                    Some(ShapeStroke {
                        color: ColorRgba::from_u8(20, 20, 20, 255),
                        width: 2.0,
                    }),
                ),
                fill_variable: Some(brand_fill_id),
                stroke_variable: Some(brand_stroke_id),
            },
        )
        .expect("add timed banner shape");

    // Gradient badge active in [500ms, 1500ms).
    project
        .add_timed_shape(
            "comp-timed",
            TimedShapeLayer {
                id: "tshape-badge".to_string(),
                name: "Promo Badge".to_string(),
                timeline_in: half_sec,
                duration: one_sec,
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 520.0,
                    y: 72.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: make_gradient_ellipse(),
                fill_variable: None,
                stroke_variable: None,
            },
        )
        .expect("add timed gradient badge");

    // Hidden timed shape must never appear in eval.
    project
        .add_timed_shape(
            "comp-timed",
            TimedShapeLayer {
                id: "tshape-hidden".to_string(),
                name: "Hidden Marker".to_string(),
                timeline_in: Ticks::ZERO,
                duration: two_sec,
                visible: false,
                locked: false,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: make_divider_line(),
                fill_variable: None,
                stroke_variable: None,
            },
        )
        .expect("add hidden timed shape");

    assert_eq!(project.timed_shapes("comp-timed").len(), 3);

    let saved_path = save_project_dir(&canonical_dir, &project).expect("save timed project");
    let first_bytes = fs::read(&saved_path).expect("read zonda.json");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload timed project");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave timed project");
    assert_eq!(fs::read(&saved_path).expect("reread"), first_bytes);

    // At t = 0: only `tshape-banner` is active, with resolved Variable colors.
    let f0 = eval(&reloaded, "comp-timed", Ticks::ZERO).expect("eval t=0");
    assert_eq!(f0.layers.len(), 1);
    match &f0.layers[0] {
        EvaluatedLayer::Shape(s) => {
            assert_eq!(s.layer_id, "tshape-banner");
            assert_eq!(s.shape.fill, ShapeFill::Solid(resolved_fill));
            assert_eq!(
                s.shape.stroke,
                Some(ShapeStroke {
                    color: resolved_stroke,
                    width: 2.0,
                })
            );
        }
        other => panic!("expected timed Shape at t=0, got {other:?}"),
    }

    // At t = 500ms: both `tshape-banner` and `tshape-badge` are active in order.
    let f_mid = eval(&reloaded, "comp-timed", half_sec).expect("eval t=500ms");
    assert_eq!(f_mid.layers.len(), 2);
    assert!(matches!(&f_mid.layers[0], EvaluatedLayer::Shape(s) if s.layer_id == "tshape-banner"));
    assert!(matches!(&f_mid.layers[1], EvaluatedLayer::Shape(s) if s.layer_id == "tshape-badge"));

    // At t = 1s (exact half-open end of banner): only `tshape-badge` is active.
    let f_one = eval(&reloaded, "comp-timed", one_sec).expect("eval t=1s");
    assert_eq!(f_one.layers.len(), 1);
    assert!(matches!(&f_one.layers[0], EvaluatedLayer::Shape(s) if s.layer_id == "tshape-badge"));

    // At t = 1500ms (exact half-open end of badge): no visible shapes active.
    let f_end = eval(
        &reloaded,
        "comp-timed",
        Ticks::from_millis(1500).expect("1500ms"),
    )
    .expect("eval t=1500ms");
    assert!(f_end.layers.is_empty());
}

#[test]
fn adversarial_shape_validation_rejects_invalid_geometry_fills_strokes_variables_and_unknown_fields() {
    let make_single_shape_project = |shape: ShapeLayer| {
        let mut project = Project::new("Shape Validation", "2026-12-20T10:10:00Z").expect("new");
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
                        height: 256,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![Layer {
                            id: "s1".to_string(),
                            name: "Shape".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Shape(shape),
                        }],
                    }],
                },
            },
        );
        project
    };

    let solid_white = ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255));

    // 1. Invalid Rect dimensions and corner_radius.
    let bad_rects = [
        ShapeGeometry::Rect {
            width: 0.0,
            height: 50.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: -10.0,
            height: 50.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: f32::NAN,
            height: 50.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: f32::INFINITY,
            height: 50.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: MAX_SHAPE_DIMENSION + 1.0,
            height: 50.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: 0.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: -5.0,
            corner_radius: 0.0,
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: 50.0,
            corner_radius: -1.0,
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: 50.0,
            corner_radius: f32::NAN,
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: 50.0,
            corner_radius: f32::INFINITY,
        },
        ShapeGeometry::Rect {
            width: 40.0,
            height: 40.0,
            corner_radius: 25.0, // exceeds 0.5 * min(width, height) = 20.0
        },
        ShapeGeometry::Rect {
            width: 50.0,
            height: 50.0,
            corner_radius: MAX_SHAPE_DIMENSION + 1.0,
        },
    ];
    for geometry in bad_rects {
        let shape = ShapeLayer {
            geometry: geometry.clone(),
            fill: solid_white.clone(),
            stroke: None,
        };
        assert!(
            make_single_shape_project(shape).validate().is_err(),
            "invalid Rect geometry must fail validation: {geometry:?}"
        );
    }

    // 2. Invalid Ellipse dimensions.
    for (w, h) in [
        (0.0, 50.0),
        (-20.0, 50.0),
        (50.0, 0.0),
        (f32::NAN, 50.0),
        (50.0, f32::INFINITY),
        (MAX_SHAPE_DIMENSION + 1.0, 50.0),
    ] {
        let shape = ShapeLayer {
            geometry: ShapeGeometry::Ellipse {
                width: w,
                height: h,
            },
            fill: solid_white.clone(),
            stroke: None,
        };
        assert!(
            make_single_shape_project(shape).validate().is_err(),
            "invalid Ellipse ({w}, {h}) must fail validation"
        );
    }

    // 3. Invalid Line geometry (zero-length, non-finite, oversized).
    for (x2, y2) in [
        (0.0, 0.0),
        (f32::NAN, 10.0),
        (10.0, f32::INFINITY),
        (MAX_SHAPE_DIMENSION + 1.0, 0.0),
        (0.0, -(MAX_SHAPE_DIMENSION + 1.0)),
    ] {
        let shape = ShapeLayer {
            geometry: ShapeGeometry::Line { x2, y2 },
            fill: ShapeFill::None,
            stroke: Some(ShapeStroke {
                color: ColorRgba::from_u8(255, 255, 255, 255),
                width: 2.0,
            }),
        };
        assert!(
            make_single_shape_project(shape).validate().is_err(),
            "invalid Line ({x2}, {y2}) must fail validation"
        );
    }

    // 4. Invalid fills: bad Solid color, LinearGradient with <2 stops, >MAX_GRADIENT_STOPS,
    // non-finite angle, out-of-range offsets, unsorted offsets, bad stop color.
    let valid_rect = ShapeGeometry::Rect {
        width: 80.0,
        height: 60.0,
        corner_radius: 4.0,
    };
    let too_many_stops: Vec<GradientStop> = (0..=MAX_GRADIENT_STOPS)
        .map(|i| GradientStop {
            offset: (i as f32) / (MAX_GRADIENT_STOPS as f32),
            color: ColorRgba::from_u8(255, 255, 255, 255),
        })
        .collect();
    let bad_fills = [
        ShapeFill::Solid(ColorRgba {
            r: 1.5,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }),
        ShapeFill::Solid(ColorRgba {
            r: 0.0,
            g: f32::NAN,
            b: 0.0,
            a: 1.0,
        }),
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![GradientStop {
                offset: 0.0,
                color: ColorRgba::from_u8(255, 0, 0, 255),
            }],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: too_many_stops,
        },
        ShapeFill::LinearGradient {
            angle_deg: f32::NAN,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: ColorRgba::from_u8(255, 0, 0, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: ColorRgba::from_u8(0, 0, 255, 255),
                },
            ],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![
                GradientStop {
                    offset: -0.1,
                    color: ColorRgba::from_u8(255, 0, 0, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: ColorRgba::from_u8(0, 0, 255, 255),
                },
            ],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: ColorRgba::from_u8(255, 0, 0, 255),
                },
                GradientStop {
                    offset: 1.05,
                    color: ColorRgba::from_u8(0, 0, 255, 255),
                },
            ],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![
                GradientStop {
                    offset: 0.8,
                    color: ColorRgba::from_u8(255, 0, 0, 255),
                },
                GradientStop {
                    offset: 0.2,
                    color: ColorRgba::from_u8(0, 0, 255, 255),
                },
            ],
        },
        ShapeFill::LinearGradient {
            angle_deg: 0.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: ColorRgba {
                        r: -0.1,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                },
                GradientStop {
                    offset: 1.0,
                    color: ColorRgba::from_u8(0, 0, 255, 255),
                },
            ],
        },
    ];
    for fill in bad_fills {
        let shape = ShapeLayer {
            geometry: valid_rect.clone(),
            fill: fill.clone(),
            stroke: None,
        };
        assert!(
            make_single_shape_project(shape).validate().is_err(),
            "invalid ShapeFill must fail validation: {fill:?}"
        );
    }

    // 5. Invalid strokes (zero/negative/NaN/Inf/oversized width, bad color).
    for bad_stroke in [
        ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 255),
            width: 0.0,
        },
        ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 255),
            width: -2.0,
        },
        ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 255),
            width: f32::NAN,
        },
        ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 255),
            width: f32::INFINITY,
        },
        ShapeStroke {
            color: ColorRgba::from_u8(255, 255, 255, 255),
            width: MAX_SHAPE_STROKE_WIDTH + 1.0,
        },
        ShapeStroke {
            color: ColorRgba {
                r: 0.0,
                g: 0.0,
                b: 2.0,
                a: 1.0,
            },
            width: 2.0,
        },
    ] {
        let shape = ShapeLayer {
            geometry: valid_rect.clone(),
            fill: solid_white.clone(),
            stroke: Some(bad_stroke.clone()),
        };
        assert!(
            make_single_shape_project(shape).validate().is_err(),
            "invalid ShapeStroke must fail validation: {bad_stroke:?}"
        );
    }

    // 6. Variable binding target & type mismatch checks.
    let tmp = TempDir::new().expect("tempdir");
    let (_, base) = seed_static_shape_project(&tmp, "bad-var-bindings");
    let color_id = VariableId::new("color.ok").expect("id");
    let string_id = VariableId::new("copy.not_color").expect("id");

    // 6a. ShapeFillColor bound to a Text layer -> UnsupportedBindingTarget.
    let mut wrong_layer_kind = base.clone();
    wrong_layer_kind.variables.insert(
        color_id.clone(),
        Variable {
            id: color_id.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(255, 0, 0, 255)),
            ext: BTreeMap::new(),
        },
    );
    wrong_layer_kind
        .variable_bindings
        .push(LayerVariableBinding {
            composition_id: "comp-shapes".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            property: LayerProperty::ShapeFillColor,
            variable_id: color_id.clone(),
        });
    assert!(matches!(
        wrong_layer_kind.validate(),
        Err(DocError::UnsupportedBindingTarget {
            property: LayerProperty::ShapeFillColor,
            ..
        })
    ));

    // 6b. String variable bound to ShapeStrokeColor -> VariableTypeMismatch.
    let mut wrong_var_type = base.clone();
    wrong_var_type.variables.insert(
        string_id.clone(),
        Variable {
            id: string_id.clone(),
            name: None,
            value: VariableValue::String("not-a-color".to_string()),
            ext: BTreeMap::new(),
        },
    );
    wrong_var_type.variable_bindings.push(LayerVariableBinding {
        composition_id: "comp-shapes".to_string(),
        page_id: "page-1".to_string(),
        layer_id: "shape-card".to_string(),
        property: LayerProperty::ShapeStrokeColor,
        variable_id: string_id.clone(),
    });
    assert!(matches!(
        wrong_var_type.validate(),
        Err(DocError::VariableTypeMismatch {
            expected: VariableType::Color,
            actual: VariableType::String,
            ..
        })
    ));

    // 6c. TimedShapeLayer attached to static composition is rejected.
    let mut bad_timed_target = base;
    let err = bad_timed_target
        .add_timed_shape(
            "comp-shapes",
            TimedShapeLayer {
                id: "ts-bad".to_string(),
                name: "Wrong Comp".to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_seconds(1).expect("1s"),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D::identity(),
                shape: make_divider_line(),
                fill_variable: None,
                stroke_variable: None,
            },
        )
        .expect_err("timed shape on static composition must fail");
    assert!(matches!(err, DocError::InvalidField { .. }));

    // 7. Untrusted JSON with unknown fields inside ShapeLayer is rejected (`deny_unknown_fields`).
    let rogue_shape_json = r#"{
        "schema_version": 1,
        "title": "Rogue Shape",
        "created_at": "2026-12-20T10:00:00Z",
        "updated_at": "2026-12-20T10:00:00Z",
        "compositions": {
            "c1": {
                "id": "c1",
                "name": "C1",
                "body": {
                    "kind": "static",
                    "pages": [{
                        "id": "p1",
                        "name": "P1",
                        "width": 200,
                        "height": 200,
                        "background": { "r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0 },
                        "layers": [{
                            "id": "s1",
                            "name": "S1",
                            "visible": true,
                            "opacity": 1.0,
                            "transform": { "x": 100.0, "y": 100.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                            "content": {
                                "kind": "shape",
                                "geometry": { "primitive": "rect", "width": 80.0, "height": 40.0, "corner_radius": 8.0 },
                                "fill": { "kind": "solid", "r": 1.0, "g": 0.5, "b": 0.0, "a": 1.0 },
                                "unexpected_rogue_field": 123
                            }
                        }]
                    }]
                }
            }
        }
    }"#;
    let err = Project::from_json_str(rogue_shape_json)
        .expect_err("unknown field in Shape layer JSON must be rejected");
    assert!(matches!(err, DocError::MalformedJson { .. }));

    // 8. Verify ADR-0001 firewall: zonda-doc contains zero rune imports.
    let doc_cargo = fs::read_to_string(repo_root().join("crates/zonda-doc/Cargo.toml"))
        .expect("read zonda-doc Cargo.toml");
    assert!(!doc_cargo.contains("rune"));
}
