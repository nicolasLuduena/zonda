//! Frozen acceptance tests for Issue #179: layout diagnostics measure a Shape by what is drawn,
//! stroke included.
//!
//! A stroke is centered on the outline of a Rect or an Ellipse, so half of it lies outside. A Line
//! is centered on its layer, and its stroke reaches half a stroke width past both endpoints.

use zonda_doc::{
    ColorRgba, EvaluatedFilteredLayer, EvaluatedLayer, EvaluatedScene, EvaluatedShaderPass,
    EvaluatedShapeLayer, EvaluatedVisualSource, ShaderKind, ShaderSource, ShapeFill, ShapeGeometry,
    ShapeLayer, ShapeStroke, Transform2D,
};
use zonda_proto::{
    CanvasEdge, LayoutDiagnostic, LayoutDiagnosticReport, LayoutDiagnosticsConfig, SafeZoneBounds,
    SafeZoneKind, evaluate_scene_layout_diagnostics,
};

const CANVAS: u32 = 1000;
const TOLERANCE: f32 = 0.05;

const RECT: ShapeGeometry = ShapeGeometry::Rect {
    width: 100.0,
    height: 60.0,
    corner_radius: 0.0,
};
const ELLIPSE: ShapeGeometry = ShapeGeometry::Ellipse {
    width: 100.0,
    height: 60.0,
};

fn line(x2: f32, y2: f32) -> ShapeGeometry {
    ShapeGeometry::Line { x2, y2 }
}

fn shape(
    geometry: ShapeGeometry,
    stroke_width: Option<f32>,
    transform: Transform2D,
) -> EvaluatedShapeLayer {
    let color = ColorRgba::from_u8(255, 255, 255, 255);
    EvaluatedShapeLayer {
        layer_id: "badge".to_string(),
        shape: ShapeLayer {
            geometry,
            fill: ShapeFill::Solid(color),
            stroke: stroke_width.map(|width| ShapeStroke { color, width }),
        },
        transform,
        opacity: 1.0,
    }
}

fn at(x: f32, y: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        ..Transform2D::identity()
    }
}

fn diagnose(layer: EvaluatedLayer) -> LayoutDiagnosticReport {
    let scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "comp".to_string(),
        page_id: "page".to_string(),
        canvas_width: CANVAS,
        canvas_height: CANVAS,
        output_width: CANVAS,
        output_height: CANVAS,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![layer],
    };
    let config = LayoutDiagnosticsConfig {
        safe_zones: Some(SafeZoneBounds::standard_90_80()),
        ..LayoutDiagnosticsConfig::default()
    };
    evaluate_scene_layout_diagnostics(&scene, &config, |_, _, _| Ok([1.0, 1.0]))
        .expect("evaluate diagnostics")
}

fn overshoot(report: &LayoutDiagnosticReport, edge: CanvasEdge) -> f32 {
    let overshoots = report
        .diagnostics
        .iter()
        .filter_map(|diagnostic| match diagnostic {
            LayoutDiagnostic::OutOfBounds {
                edge: found,
                overshoot_px,
                ..
            } if *found == edge => Some(*overshoot_px),
            _ => None,
        });
    overshoots.sum()
}

/// Diagnosed `[left, top, right, bottom]` distances from the layer's position, read from how far
/// it sticks out when that position is a corner of the canvas.
fn extents(geometry: ShapeGeometry, stroke_width: Option<f32>, placed: Transform2D) -> [f32; 4] {
    let far = CANVAS as f32;
    let diagnose_at = |x, y| {
        let transform = Transform2D { x, y, ..placed };
        diagnose(EvaluatedLayer::Shape(shape(
            geometry.clone(),
            stroke_width,
            transform,
        )))
    };
    let top_left = diagnose_at(0.0, 0.0);
    let bottom_right = diagnose_at(far, far);
    [
        overshoot(&top_left, CanvasEdge::Left),
        overshoot(&top_left, CanvasEdge::Top),
        overshoot(&bottom_right, CanvasEdge::Right),
        overshoot(&bottom_right, CanvasEdge::Bottom),
    ]
}

/// Asserts that the shape reaches `half_width` and `half_height` from its center.
#[track_caller]
fn assert_extents(what: &str, actual: [f32; 4], [half_width, half_height]: [f32; 2]) {
    let expected = [half_width, half_height, half_width, half_height];
    let matches = actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| (actual - expected).abs() <= TOLERANCE);
    assert!(matches, "{what}: expected {expected:?}, got {actual:?}");
}

#[test]
fn rect_and_ellipse_bounds_include_half_the_stroke_on_every_side() {
    let still = Transform2D::identity();
    for (name, geometry) in [("rect", RECT), ("ellipse", ELLIPSE)] {
        let plain = extents(geometry.clone(), None, still);
        assert_extents(&format!("{name} without a stroke"), plain, [50.0, 30.0]);
        let stroked = extents(geometry, Some(16.0), still);
        assert_extents(&format!("{name} with a stroke"), stroked, [58.0, 38.0]);
    }
}

#[test]
fn line_bounds_cover_both_endpoints_and_the_stroke() {
    let still = Transform2D::identity();
    for (name, geometry, expected) in [
        ("diagonal", line(100.0, 60.0), [55.0, 35.0]),
        ("backward diagonal", line(-100.0, 60.0), [55.0, 35.0]),
        ("horizontal", line(100.0, 0.0), [55.0, 5.0]),
        ("vertical", line(0.0, -60.0), [5.0, 35.0]),
        ("shorter than its stroke", line(4.0, 3.0), [7.0, 6.5]),
    ] {
        assert_extents(name, extents(geometry, Some(10.0), still), expected);
    }
}

/// Nothing is drawn for such a line, so no bound may lie past its endpoints.
#[test]
fn a_line_without_a_stroke_gets_no_invented_one() {
    let still = Transform2D::identity();
    for (name, geometry, [half_width, half_height]) in [
        ("horizontal", line(100.0, 0.0), [50.0, 0.0]),
        ("vertical", line(0.0, 60.0), [0.0, 30.0]),
        ("diagonal", line(100.0, 0.2), [50.0, 0.1]),
    ] {
        let actual = extents(geometry, None, still);
        let limits = [half_width, half_height, half_width, half_height];
        let fits = actual
            .iter()
            .zip(limits)
            .all(|(actual, limit)| *actual <= limit + TOLERANCE);
        assert!(fits, "{name}: expected at most {limits:?}, got {actual:?}");
    }
}

#[test]
fn stroke_bounds_follow_scale_and_rotation() {
    let scaled = Transform2D {
        scale_x: 2.0,
        scale_y: -0.5,
        ..Transform2D::identity()
    };
    let turned = Transform2D {
        rotation_deg: 90.0,
        ..scaled
    };
    let line = line(100.0, 60.0);
    for (name, geometry) in [("rect", RECT), ("ellipse", ELLIPSE), ("line", line)] {
        let stroked = extents(geometry.clone(), Some(16.0), scaled);
        assert_extents(&format!("scaled {name}"), stroked, [116.0, 19.0]);
        let stroked = extents(geometry, Some(16.0), turned);
        assert_extents(&format!("turned {name}"), stroked, [19.0, 116.0]);
    }
}

#[test]
fn only_the_stroke_outside_the_canvas_or_the_safe_zone_is_reported() {
    let safe_overlap = |report: &LayoutDiagnosticReport| {
        let overlaps = report
            .diagnostics
            .iter()
            .filter_map(|diagnostic| match diagnostic {
                LayoutDiagnostic::SafeZoneViolation {
                    zone_kind: SafeZoneKind::ActionSafe,
                    overlap_px,
                    ..
                } => Some(*overlap_px),
                _ => None,
            });
        overlaps.sum::<f32>()
    };
    // Centered 50 px from the left edge, the rect itself is flush with it.
    let layer = |stroke, x| EvaluatedLayer::Shape(shape(RECT, stroke, at(x, 500.0)));

    let flush = diagnose(layer(None, 50.0));
    assert_eq!(overshoot(&flush, CanvasEdge::Left), 0.0);
    let stroked = diagnose(layer(Some(12.0), 50.0));
    assert!((overshoot(&stroked, CanvasEdge::Left) - 6.0).abs() <= TOLERANCE);

    // The action-safe zone starts 50 px from the edge.
    let inside = diagnose(layer(None, 101.0));
    assert!(inside.diagnostics.is_empty(), "{:?}", inside.diagnostics);
    let stroked = diagnose(layer(Some(12.0), 101.0));
    assert_eq!(overshoot(&stroked, CanvasEdge::Left), 0.0);
    assert!((safe_overlap(&stroked) - 5.0).abs() <= TOLERANCE);
}

#[test]
fn a_filtered_shape_has_the_bounds_of_the_plain_one() {
    let source = shape(ELLIPSE, Some(16.0), at(0.0, 0.0));
    let filter = EvaluatedShaderPass {
        binding_id: "fx".to_string(),
        shader_id: "shader".to_string(),
        kind: ShaderKind::Filter,
        source: ShaderSource::Inline {
            wgsl: String::new(),
        },
        expected_sha256: None,
        uniform_params: [[0.0; 4]; 4],
    };
    let filtered = diagnose(EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
        source: EvaluatedVisualSource::Shape(source),
        filters: vec![filter],
    })));
    assert!((overshoot(&filtered, CanvasEdge::Left) - 58.0).abs() <= TOLERANCE);
    assert!((overshoot(&filtered, CanvasEdge::Top) - 38.0).abs() <= TOLERANCE);
}
