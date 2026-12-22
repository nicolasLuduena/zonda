//! Frozen acceptance tests for Issue #179: layout diagnostics report what the renderer draws.
//!
//! Every bound is compared with the pixels of the same layer drawn by `zonda-render`, so these
//! tests hold for any way of computing it. `zondad` is the crate that joins the measurements of
//! `zonda-render` with the diagnostics of `zonda-proto`.

use std::path::Path;

use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionShadowStyle, CaptionWordState, ColorRgba, EvaluatedCaptionLayer, EvaluatedCaptionWord,
    EvaluatedFrame, EvaluatedLayer, EvaluatedShapeLayer, EvaluatedTextLayer, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment, TextStyle, Transform2D,
};
use zonda_proto::{
    CanvasEdge, LayoutDiagnostic, LayoutDiagnosticReport, LayoutDiagnosticsConfig, ProtoError,
    SafeZoneBounds, evaluate_frame_layout_diagnostics_with_captions,
};
use zonda_render::{OffscreenGpu, ProjectFonts, SceneRenderer, measure_caption, measure_text};
use zonda_time::Ticks;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
/// Rounding to whole pixels and antialiasing.
const TOLERANCE: f32 = 1.6;

const WHITE: ColorRgba = gray(1.0);
const BLACK: ColorRgba = gray(0.0);
const CLEAR: ColorRgba = ColorRgba { a: 0.0, ..BLACK };

const fn gray(level: f32) -> ColorRgba {
    ColorRgba {
        r: level,
        g: level,
        b: level,
        a: 1.0,
    }
}

fn frame(layers: Vec<EvaluatedLayer>) -> EvaluatedFrame {
    EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp".to_string(),
        page_id: None,
        canvas_width: WIDTH,
        canvas_height: HEIGHT,
        output_width: WIDTH,
        output_height: HEIGHT,
        background: WHITE,
        layers,
    }
}

fn diagnose(layers: Vec<EvaluatedLayer>) -> LayoutDiagnosticReport {
    let config = LayoutDiagnosticsConfig {
        safe_zones: Some(SafeZoneBounds::standard_90_80()),
        ..LayoutDiagnosticsConfig::default()
    };
    let fonts = ProjectFonts::default();
    let failed = |_| ProtoError::InvalidField {
        field: "text",
        reason: "cannot be measured",
    };
    evaluate_frame_layout_diagnostics_with_captions(
        &frame(layers),
        &config,
        |text, language, style| measure_text(text, language, style, &fonts).map_err(failed),
        |caption| measure_caption(caption, &fonts).map_err(failed),
    )
    .expect("evaluate diagnostics")
}

/// Distances `[left, top, right, bottom]` from the position of a layer to its edges.
type Extents = [f32; 4];

/// Extents that diagnostics give to `layer`, read from how far it sticks out when its position is
/// a corner of the canvas.
fn diagnosed(layer: impl Fn(f32, f32) -> EvaluatedLayer) -> Extents {
    let top_left = diagnose(vec![layer(0.0, 0.0)]);
    let bottom_right = diagnose(vec![layer(WIDTH as f32, HEIGHT as f32)]);
    [
        overshoot(&top_left, CanvasEdge::Left),
        overshoot(&top_left, CanvasEdge::Top),
        overshoot(&bottom_right, CanvasEdge::Right),
        overshoot(&bottom_right, CanvasEdge::Bottom),
    ]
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

/// Extents of the pixels that the renderer draws for `layer` in the middle of the canvas.
fn drawn(gpu: &OffscreenGpu, layer: impl Fn(f32, f32) -> EvaluatedLayer) -> Extents {
    let [x, y] = [WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0];
    let mut renderer = SceneRenderer::new();
    // No layer reads a Project file.
    let image = gpu
        .render_frame_rgba(&mut renderer, Path::new("."), &frame(vec![layer(x, y)]))
        .expect("render layer");
    let mut bounds: Option<Extents> = None;
    for (index, pixel) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        if *pixel == [255; 4] {
            continue;
        }
        let left = (index % WIDTH as usize) as f32;
        let top = (index / WIDTH as usize) as f32;
        let pixel = [x - left, y - top, left + 1.0 - x, top + 1.0 - y];
        bounds = Some(bounds.map_or(pixel, |bounds| max(bounds, pixel)));
    }
    let bounds = bounds.expect("the layer draws something");
    let canvas = [x, y, x, y];
    assert!(
        bounds.iter().zip(canvas).all(|(edge, limit)| *edge < limit),
        "the test layer must fit in the canvas: {bounds:?}"
    );
    bounds
}

fn max(a: Extents, b: Extents) -> Extents {
    std::array::from_fn(|edge| a[edge].max(b[edge]))
}

/// Asserts that every diagnosed edge reaches the drawn pixels, and stays within `limit`.
#[track_caller]
fn assert_bounds(what: &str, diagnosed: Extents, drawn: Extents, limit: Extents) {
    let covers = (0..4).all(|edge| diagnosed[edge] >= drawn[edge] - TOLERANCE);
    assert!(
        covers,
        "{what}: diagnosed {diagnosed:?} leaves out drawn pixels {drawn:?}"
    );
    let is_tight = (0..4).all(|edge| diagnosed[edge] <= limit[edge] + TOLERANCE);
    assert!(
        is_tight,
        "{what}: diagnosed {diagnosed:?} is larger than {limit:?}"
    );
}

fn caption(x: f32, y: f32) -> EvaluatedCaptionLayer {
    let mut byte_start = 0;
    let words = ["Quick", "jumps"]
        .iter()
        .enumerate()
        .map(|(word_index, word)| {
            let byte_end = byte_start + word.len();
            let evaluated = EvaluatedCaptionWord {
                clip_id: format!("clip-{word_index}"),
                word_index,
                text: (*word).to_string(),
                byte_start,
                byte_end,
                state: if word_index == 0 {
                    CaptionWordState::Active
                } else {
                    CaptionWordState::Upcoming
                },
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_seconds(1).expect("1s"),
                elapsed_ticks: Ticks::ZERO,
                progress_bps: 0,
                progress: 0.0,
                scale: 1.0,
                color: BLACK,
                font_weight: 700,
            };
            byte_start = byte_end + 1;
            evaluated
        })
        .collect();
    EvaluatedCaptionLayer {
        track_id: "captions".to_string(),
        active_clip_id: Some("clip-0".to_string()),
        active_word_index: Some(0),
        full_text: "Quick jumps".to_string(),
        language: "en".to_string(),
        mode: CaptionAnimationMode::WordHighlight,
        font_family: "Liberation Sans".to_string(),
        font_size: 32.0,
        alignment: TextAlignment::Center,
        max_width: None,
        base_color: BLACK,
        active_color: BLACK,
        spoken_color: BLACK,
        background_pill: None,
        outline: None,
        shadow: None,
        words,
        transform: Transform2D {
            x,
            y,
            ..Transform2D::identity()
        },
        opacity: 1.0,
    }
}

fn pill(scope: CaptionPillScope, padding_x: f32, padding_y: f32) -> CaptionPillStyle {
    CaptionPillStyle {
        scope,
        color: gray(0.4),
        padding_x,
        padding_y,
        corner_radius: 6.0,
    }
}

fn shadow(offset_x: f32, offset_y: f32, blur_px: f32) -> CaptionShadowStyle {
    CaptionShadowStyle {
        color: BLACK,
        offset_x,
        offset_y,
        blur_px,
    }
}

const OUTLINE: CaptionOutlineStyle = CaptionOutlineStyle {
    color: gray(0.3),
    width_px: 14.0,
};

/// Extents of the layout box, which every caption bound includes.
fn layout_box(caption: &EvaluatedCaptionLayer) -> Extents {
    let measured = measure_caption(caption, &ProjectFonts::default()).expect("measure caption");
    let transform = caption.transform;
    let half_width = measured.size[0] * transform.scale_x.abs() / 2.0;
    let half_height = measured.size[1] * transform.scale_y.abs() / 2.0;
    match transform.rotation_deg {
        0.0 => [half_width, half_height, half_width, half_height],
        90.0 => [half_height, half_width, half_height, half_width],
        other => unreachable!("no test turns a caption by {other} degrees"),
    }
}

/// Asserts that the diagnosed bounds of a caption are those of its layout box and drawn pixels.
#[track_caller]
fn assert_caption_bounds(
    gpu: &OffscreenGpu,
    what: &str,
    decorate: impl Fn(&mut EvaluatedCaptionLayer),
) {
    let decorated = |x, y| {
        let mut caption = caption(x, y);
        decorate(&mut caption);
        caption
    };
    let layer = |x, y| EvaluatedLayer::Caption(decorated(x, y));
    let drawn = drawn(gpu, layer);
    let limit = max(drawn, layout_box(&decorated(0.0, 0.0)));
    assert_bounds(what, diagnosed(layer), drawn, limit);
}

#[test]
fn caption_bounds_include_the_pill() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    assert_caption_bounds(&gpu, "phrase pill", |caption| {
        caption.background_pill = Some(pill(CaptionPillScope::Phrase, 40.0, 30.0));
    });
    // Only the first word has a pill, so the right side does not grow as much as the left one.
    assert_caption_bounds(&gpu, "pill of the active word", |caption| {
        caption.background_pill = Some(pill(CaptionPillScope::ActiveWord, 40.0, 30.0));
    });
}

#[test]
fn caption_bounds_include_the_outline() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    assert_caption_bounds(&gpu, "outline", |caption| caption.outline = Some(OUTLINE));
}

#[test]
fn caption_bounds_include_the_shadow_only_on_the_sides_it_falls() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    for (name, shadow) in [
        ("shadow to the bottom right", shadow(30.0, 40.0, 0.0)),
        ("shadow to the top left", shadow(-35.0, -25.0, 0.0)),
        ("blurred shadow", shadow(0.0, 20.0, 6.0)),
    ] {
        assert_caption_bounds(&gpu, name, |caption| caption.shadow = Some(shadow));
    }
}

#[test]
fn bounds_of_a_decorated_caption_follow_scale_and_rotation() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let decorate = |caption: &mut EvaluatedCaptionLayer| {
        caption.background_pill = Some(pill(CaptionPillScope::Phrase, 20.0, 12.0));
        caption.outline = Some(OUTLINE);
        caption.shadow = Some(shadow(45.0, 30.0, 0.0));
    };
    assert_caption_bounds(&gpu, "decorated", decorate);
    assert_caption_bounds(&gpu, "scaled", |caption| {
        decorate(caption);
        caption.transform.scale_x = 1.5;
        caption.transform.scale_y = 2.0;
    });
    assert_caption_bounds(&gpu, "turned", |caption| {
        decorate(caption);
        caption.transform.rotation_deg = 90.0;
    });
}

#[test]
fn invisible_caption_decorations_do_not_move_the_bounds() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    assert_caption_bounds(&gpu, "undecorated", |_| {});
    assert_caption_bounds(&gpu, "clear decorations", |caption| {
        caption.background_pill = Some(CaptionPillStyle {
            color: CLEAR,
            ..pill(CaptionPillScope::Phrase, 60.0, 60.0)
        });
        caption.outline = Some(CaptionOutlineStyle {
            color: CLEAR,
            ..OUTLINE
        });
        caption.shadow = Some(CaptionShadowStyle {
            color: CLEAR,
            ..shadow(60.0, 60.0, 4.0)
        });
    });
    assert_caption_bounds(&gpu, "decorations without a size", |caption| {
        caption.background_pill = Some(pill(CaptionPillScope::None, 60.0, 60.0));
        caption.outline = Some(CaptionOutlineStyle {
            width_px: 0.0,
            ..OUTLINE
        });
    });
}

fn safe_zone_violations(report: &LayoutDiagnosticReport) -> usize {
    let is_violation = |diagnostic: &&LayoutDiagnostic| {
        matches!(diagnostic, LayoutDiagnostic::SafeZoneViolation { .. })
    };
    report.diagnostics.iter().filter(is_violation).count()
}

#[test]
fn a_pill_or_shadow_outside_the_canvas_is_out_of_bounds() {
    // The layout box starts 10 px below the top edge.
    let mut inside = caption(WIDTH as f32 / 2.0, 0.0);
    inside.transform.y = layout_box(&inside)[1] + 10.0;
    let mut pilled = inside.clone();
    pilled.background_pill = Some(pill(CaptionPillScope::Phrase, 5.0, 50.0));
    let mut shaded = inside.clone();
    shaded.shadow = Some(shadow(0.0, -60.0, 0.0));

    let plain = diagnose(vec![EvaluatedLayer::Caption(inside)]);
    assert_eq!(overshoot(&plain, CanvasEdge::Top), 0.0);
    for decorated in [pilled, shaded] {
        let report = diagnose(vec![EvaluatedLayer::Caption(decorated)]);
        let top = overshoot(&report, CanvasEdge::Top);
        assert!(
            top > 10.0,
            "expected top overshoot: {:?}",
            report.diagnostics
        );
        for edge in [CanvasEdge::Left, CanvasEdge::Right, CanvasEdge::Bottom] {
            assert_eq!(overshoot(&report, edge), 0.0, "{edge:?}");
        }
    }
}

#[test]
fn a_pill_or_shadow_outside_the_title_safe_zone_is_a_violation() {
    // The layout box starts 10 px inside the title-safe zone, which begins at 10% of the height.
    let mut inside = caption(WIDTH as f32 / 2.0, 0.0);
    inside.transform.y = HEIGHT as f32 * 0.1 + layout_box(&inside)[1] + 10.0;
    let mut pilled = inside.clone();
    pilled.background_pill = Some(pill(CaptionPillScope::Phrase, 5.0, 40.0));
    let mut shaded = inside.clone();
    shaded.shadow = Some(shadow(0.0, -45.0, 0.0));

    let plain = diagnose(vec![EvaluatedLayer::Caption(inside)]);
    assert_eq!(plain.diagnostics, []);
    for decorated in [pilled, shaded] {
        let report = diagnose(vec![EvaluatedLayer::Caption(decorated)]);
        assert_eq!(safe_zone_violations(&report), 1, "{:?}", report.diagnostics);
    }
}

#[test]
fn a_pill_that_covers_other_text_is_a_collision() {
    let title = EvaluatedLayer::Text(EvaluatedTextLayer {
        layer_id: "title".to_string(),
        text: "Title".to_string(),
        language: "en".to_string(),
        style: TextStyle {
            font_family: "Liberation Sans".to_string(),
            font_size: 24.0,
            font_weight: 700,
            color: BLACK,
            alignment: TextAlignment::Center,
            max_width: None,
        },
        transform: Transform2D {
            x: WIDTH as f32 / 2.0,
            y: HEIGHT as f32 / 2.0 - 60.0,
            ..Transform2D::identity()
        },
        opacity: 1.0,
    });
    let below = caption(WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0);
    let mut pilled = below.clone();
    pilled.background_pill = Some(pill(CaptionPillScope::Phrase, 10.0, 70.0));

    let plain = diagnose(vec![title.clone(), EvaluatedLayer::Caption(below)]);
    assert_eq!(plain.diagnostics, []);
    let report = diagnose(vec![title, EvaluatedLayer::Caption(pilled)]);
    let collides = matches!(
        report.diagnostics.as_slice(),
        [LayoutDiagnostic::TextShapeCollision { layer_id, other_layer_id, .. }]
            if layer_id == "title" && other_layer_id == "clip-0"
    );
    assert!(collides, "expected one collision: {:?}", report.diagnostics);
}

/// Text overflow is about the text and its box. Padding around it is not text.
#[test]
fn decorations_do_not_count_as_text_overflow() {
    let mut wide = caption(WIDTH as f32 / 2.0, HEIGHT as f32 / 2.0);
    // The text fits in its box, and the pill is wider than it.
    wide.max_width = Some(200.0);
    wide.background_pill = Some(pill(CaptionPillScope::Phrase, 120.0, 20.0));
    wide.shadow = Some(shadow(128.0, 0.0, 0.0));
    assert_eq!(layout_box(&wide)[0], 100.0);
    // The layout box starts below the 5% text margin, and the pill enters it.
    let mut high = caption(WIDTH as f32 / 2.0, 0.0);
    high.transform.y = HEIGHT as f32 * 0.05 + layout_box(&high)[1] + 5.0;
    high.background_pill = Some(pill(CaptionPillScope::Phrase, 5.0, 25.0));
    for caption in [wide, high] {
        let report = diagnose(vec![EvaluatedLayer::Caption(caption)]);
        let overflows = report
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic, LayoutDiagnostic::TextOverflow { .. }));
        assert!(!overflows, "{:?}", report.diagnostics);
    }
}

fn shape(geometry: &ShapeGeometry, transform: Transform2D) -> impl Fn(f32, f32) -> EvaluatedLayer {
    let shape = ShapeLayer {
        geometry: geometry.clone(),
        fill: ShapeFill::Solid(gray(0.5)),
        stroke: Some(ShapeStroke {
            color: BLACK,
            width: 18.0,
        }),
    };
    move |x, y| {
        EvaluatedLayer::Shape(EvaluatedShapeLayer {
            layer_id: "badge".to_string(),
            shape: shape.clone(),
            transform: Transform2D { x, y, ..transform },
            opacity: 1.0,
        })
    }
}

fn shapes() -> [(&'static str, ShapeGeometry, [f32; 2]); 5] {
    let rect = ShapeGeometry::Rect {
        width: 150.0,
        height: 80.0,
        corner_radius: 12.0,
    };
    let ellipse = ShapeGeometry::Ellipse {
        width: 150.0,
        height: 80.0,
    };
    let line = |x2, y2| ShapeGeometry::Line { x2, y2 };
    [
        ("rect", rect, [168.0, 98.0]),
        ("ellipse", ellipse, [168.0, 98.0]),
        ("diagonal line", line(150.0, -80.0), [168.0, 98.0]),
        ("horizontal line", line(150.0, 0.0), [168.0, 18.0]),
        ("vertical line", line(0.0, 80.0), [18.0, 98.0]),
    ]
}

#[test]
fn shape_bounds_match_the_drawn_stroke() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let placed = Transform2D::identity();
    let scaled = Transform2D {
        scale_x: 1.5,
        scale_y: 0.75,
        ..placed
    };
    let turned = Transform2D {
        rotation_deg: 90.0,
        ..scaled
    };
    for (name, geometry, _) in shapes() {
        for (how, transform) in [("placed", placed), ("scaled", scaled), ("turned", turned)] {
            let layer = shape(&geometry, transform);
            let drawn = drawn(&gpu, &layer);
            assert_bounds(&format!("{name}, {how}"), diagnosed(&layer), drawn, drawn);
        }
    }
}

#[test]
fn bounds_of_a_turned_shape_lie_between_its_pixels_and_its_turned_box() {
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let turned = Transform2D {
        rotation_deg: 30.0,
        ..Transform2D::identity()
    };
    let (sin, cos) = 30.0_f32.to_radians().sin_cos();
    for (name, geometry, [width, height]) in shapes() {
        let layer = shape(&geometry, turned);
        let half_width = (width * cos + height * sin) / 2.0;
        let half_height = (width * sin + height * cos) / 2.0;
        let turned_box = [half_width, half_height, half_width, half_height];
        let drawn = drawn(&gpu, &layer);
        assert_bounds(name, diagnosed(&layer), drawn, turned_box);
    }
}
