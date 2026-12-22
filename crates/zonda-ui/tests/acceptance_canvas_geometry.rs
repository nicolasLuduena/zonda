//! Frozen acceptance tests for Issue #178, pure geometry and Transaction builders:
//! - A corner drag keeps the sign of both scale axes, follows the pointer, and leaves the opposite
//!   corner where it was, for every flip, rotation and handle.
//! - A canvas click hits an ellipse or a rounded Rect where the renderer draws it, stroke included,
//!   and falls through its transparent corners to the Layer below.
//! - Inspector Transactions keep mirrored scales and every font size `zonda-doc` accepts.

use std::collections::VecDeque;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, GradientStop, Layer, LayerKind, LayerProperty,
    LayerVariableBinding, MAX_FONT_SIZE, MIN_FONT_SIZE, Page, Project, ShapeFill, ShapeGeometry,
    ShapeLayer, ShapeStroke, TextAlignment, TextStyle, Transform2D, Variable, VariableId,
    VariableValue, eval_static_composition_pages,
};
use zonda_proto::{Command, Transaction};
use zonda_render::{OffscreenGpu, SceneRenderer};
use zonda_ui::canvas_transform::{
    CanvasManipulationState, DragCommitOutcome, MAX_LAYER_SCALE, MIN_LAYER_SCALE, ScaleHandle,
    compute_layer_bounds, hit_test_layer_at_canvas_point, layer_natural_size,
};
use zonda_ui::inspector_view::{build_inspector_text_font_size_tx, build_inspector_transform_tx};

const COMP: &str = "comp-1";
const PAGE: &str = "page-1";
const CANVAS: [u32; 2] = [240, 200];
const WHITE: ColorRgba = ColorRgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

fn at(x: f32, y: f32, scale: [f32; 2], rotation_deg: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x: scale[0],
        scale_y: scale[1],
        rotation_deg,
    }
}

fn shape(
    id: &str,
    transform: Transform2D,
    geometry: ShapeGeometry,
    fill: ShapeFill,
    stroke_width: Option<f32>,
) -> Layer {
    Layer {
        id: id.to_string(),
        name: id.to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform,
        content: LayerKind::Shape(ShapeLayer {
            geometry,
            fill,
            stroke: stroke_width.map(|width| ShapeStroke {
                color: WHITE,
                width,
            }),
        }),
    }
}

fn rect(width: f32, height: f32, corner_radius: f32) -> ShapeGeometry {
    ShapeGeometry::Rect {
        width,
        height,
        corner_radius,
    }
}

fn ellipse(width: f32, height: f32) -> ShapeGeometry {
    ShapeGeometry::Ellipse { width, height }
}

fn project_with(layers: Vec<Layer>) -> Project {
    let mut project = Project::new("Geometry", "2026-12-22T00:00:00Z").expect("project");
    project.compositions.insert(
        COMP.to_string(),
        Composition {
            id: COMP.to_string(),
            name: "Stage".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: PAGE.to_string(),
                    name: "Page 1".to_string(),
                    width: CANVAS[0],
                    height: CANVAS[1],
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers,
                }],
            },
        },
    );
    project
}

fn page(project: &Project) -> &Page {
    match &project.compositions[COMP].body {
        CompositionKind::Static { pages } => &pages[0],
        CompositionKind::Timed { .. } => panic!("expected a static composition"),
    }
}

fn assert_near(actual: [f32; 2], expected: [f32; 2], what: &str) {
    assert!(
        (actual[0] - expected[0]).abs() < 0.02 && (actual[1] - expected[1]).abs() < 0.02,
        "{what}: expected {expected:?}, got {actual:?}"
    );
}

// --- Corner scaling ------------------------------------------------------------------------------

#[test]
fn corner_drag_on_flipped_layer_keeps_sign_follows_pointer_and_anchors_opposite_corner() {
    const SIZE: [f32; 2] = [100.0, 60.0];
    for scale in [[-1.0, 1.0], [1.0, -0.8], [-1.5, -0.5], [1.2, 0.9]] {
        for rotation in [0.0, 90.0, 33.0, -160.0] {
            let start = at(110.0, 90.0, scale, rotation);
            let project = project_with(vec![shape(
                "card",
                start,
                rect(SIZE[0], SIZE[1], 0.0),
                ShapeFill::Solid(WHITE),
                None,
            )]);
            let before = compute_layer_bounds(SIZE, start).expect("bounds").corners;
            for handle in ScaleHandle::ALL {
                let grabbed = handle.corner_index();
                let anchor = 3 - grabbed;
                let case = format!("scale {scale:?}, rotation {rotation}, {handle:?}");
                let mut state = CanvasManipulationState::new();
                assert!(state.begin_scale_handle_drag(
                    &project,
                    COMP,
                    page(&project),
                    "card",
                    handle,
                    before[grabbed],
                ));
                let same_sign = |t: Transform2D| {
                    assert_eq!(
                        (t.scale_x < 0.0, t.scale_y < 0.0),
                        (scale[0] < 0.0, scale[1] < 0.0),
                        "{case}: sign of {t:?}"
                    );
                };

                // Small pulls in every direction, so each axis both grows and shrinks.
                for delta in [[14.0, 9.0], [-14.0, 9.0], [14.0, -9.0], [-14.0, -9.0]] {
                    let pointer = [before[grabbed][0] + delta[0], before[grabbed][1] + delta[1]];
                    let preview = state.pointer_move(pointer).expect("preview");
                    same_sign(preview);
                    assert_eq!(preview.rotation_deg, rotation, "{case}");
                    let after = compute_layer_bounds(SIZE, preview).expect("bounds").corners;
                    assert_near(after[anchor], before[anchor], &format!("{case}: anchor"));
                    assert_near(after[grabbed], pointer, &format!("{case}: grabbed corner"));
                }

                // Far past the opposite corner, and far out: the magnitude is limited, not the sign.
                for (reach, limit) in [(-50.0, MIN_LAYER_SCALE), (500.0, MAX_LAYER_SCALE)] {
                    let pointer = [0, 1].map(|axis| {
                        before[grabbed][axis]
                            + reach * (before[grabbed][axis] - before[anchor][axis])
                    });
                    let preview = state.pointer_move(pointer).expect("limited preview");
                    same_sign(preview);
                    for magnitude in [preview.scale_x.abs(), preview.scale_y.abs()] {
                        assert!(
                            (magnitude - limit).abs() < 1e-3,
                            "{case}: {preview:?} should stop at {limit}"
                        );
                    }
                    let after = compute_layer_bounds(SIZE, preview).expect("bounds").corners;
                    assert_near(
                        after[anchor],
                        before[anchor],
                        &format!("{case}: anchor at {limit}"),
                    );
                }

                match state.pointer_up("Scale layer".to_string()) {
                    DragCommitOutcome::Commit { transform, .. } => same_sign(transform),
                    other => panic!("{case}: expected Commit, got {other:?}"),
                }
            }
        }
    }
}

// --- Shape hit-testing ---------------------------------------------------------------------------

/// What the renderer draws of `project`: `true` where the picture is not the black background.
fn drawn_pixels(gpu: &OffscreenGpu, project: &Project) -> Vec<bool> {
    let scene = eval_static_composition_pages(project, COMP)
        .expect("evaluate")
        .remove(0);
    let tmp = TempDir::new().expect("tempdir");
    let picture = gpu
        .render_scene_rgba_with_guides(&mut SceneRenderer::new(), tmp.path(), &scene, None)
        .expect("render");
    picture
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[..3].iter().any(|c| *c > 2))
        .collect()
}

/// The background around the shape. The hollow middle of an unfilled shape is not part of it.
fn surroundings(drawn: &[bool]) -> Vec<bool> {
    let [w, h] = CANVAS.map(|v| v as usize);
    let mut outside = vec![false; drawn.len()];
    let mut queue = VecDeque::from([0_usize]);
    assert!(
        !drawn[0],
        "fixture: the shape must not touch the canvas corner"
    );
    outside[0] = true;
    while let Some(i) = queue.pop_front() {
        let (x, y) = (i % w, i / w);
        for (inside, next) in [
            (x > 0, i.wrapping_sub(1)),
            (x + 1 < w, i + 1),
            (y > 0, i.wrapping_sub(w)),
            (y + 1 < h, i + w),
        ] {
            if inside && !drawn[next] && !outside[next] {
                outside[next] = true;
                queue.push_back(next);
            }
        }
    }
    outside
}

/// Compares every second pixel, except those within two pixels of an edge.
fn assert_clicks_match_picture(gpu: &OffscreenGpu, what: &str, project: &Project) {
    let [w, h] = CANVAS.map(|v| v as usize);
    let drawn = drawn_pixels(gpu, project);
    let outside = surroundings(&drawn);
    let (mut hits, mut misses) = (0, 0);
    for y in (2..h - 2).step_by(2) {
        for x in (2..w - 2).step_by(2) {
            let everywhere = |map: &[bool]| {
                (y - 2..=y + 2).all(|ny| map[ny * w + x - 2..=ny * w + x + 2].iter().all(|v| *v))
            };
            let expected = if everywhere(&drawn) {
                true
            } else if everywhere(&outside) {
                false
            } else {
                continue;
            };
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            let hit = hit_test_layer_at_canvas_point(project, page(project), point);
            assert_eq!(
                hit.is_some(),
                expected,
                "{what}: the renderer {} at {point:?}",
                if expected { "draws" } else { "draws nothing" }
            );
            if expected { hits += 1 } else { misses += 1 }
        }
    }
    assert!(
        hits > 100 && misses > 100,
        "{what}: {hits} hits, {misses} misses"
    );
}

#[test]
fn clicks_hit_ellipses_and_rounded_rects_exactly_where_they_are_drawn() {
    let solid = || ShapeFill::Solid(WHITE);
    let gradient = || ShapeFill::LinearGradient {
        angle_deg: 45.0,
        stops: [0.0, 1.0]
            .map(|offset| GradientStop {
                offset,
                color: WHITE,
            })
            .to_vec(),
    };
    let upright = at(120.0, 100.0, [1.0, 1.0], 0.0);
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    for (what, transform, geometry, fill, stroke) in [
        ("ellipse", upright, ellipse(180.0, 90.0), solid(), None),
        (
            "rotated ellipse, flipped and squeezed",
            at(120.0, 100.0, [-1.2, 0.6], 35.0),
            ellipse(120.0, 120.0),
            gradient(),
            None,
        ),
        (
            "ellipse with a wide stroke",
            at(120.0, 100.0, [1.4, -0.8], -50.0),
            ellipse(80.0, 90.0),
            solid(),
            Some(30.0),
        ),
        (
            "rounded rect",
            upright,
            rect(180.0, 120.0, 50.0),
            solid(),
            None,
        ),
        (
            "rotated rounded rect, flipped",
            at(120.0, 100.0, [-1.0, 1.3], 25.0),
            rect(140.0, 70.0, 35.0),
            gradient(),
            None,
        ),
        (
            "rounded rect with a wide stroke",
            at(120.0, 100.0, [-0.8, 1.2], 70.0),
            rect(110.0, 80.0, 20.0),
            solid(),
            Some(28.0),
        ),
        (
            "square rect with a wide stroke",
            upright,
            rect(120.0, 80.0, 0.0),
            solid(),
            Some(40.0),
        ),
        (
            "outline of an ellipse",
            at(120.0, 100.0, [1.0, 1.0], 20.0),
            ellipse(150.0, 90.0),
            ShapeFill::None,
            Some(24.0),
        ),
    ] {
        let layout_box = match geometry {
            ShapeGeometry::Rect { width, height, .. }
            | ShapeGeometry::Ellipse { width, height } => [width, height],
            ShapeGeometry::Line { .. } => unreachable!("no lines here"),
        };
        let layer = shape("shape", transform, geometry, fill, stroke);
        let project = project_with(vec![layer]);
        assert_clicks_match_picture(&gpu, what, &project);
        assert_eq!(
            layer_natural_size(&project, &page(&project).layers[0]),
            Some(layout_box),
            "{what}: selection handles keep using the layout box"
        );
    }

    // A bound fill color is drawn as a solid fill, also when the shape itself has none.
    let hollow = shape(
        "shape",
        upright,
        ellipse(180.0, 90.0),
        ShapeFill::None,
        None,
    );
    let mut project = project_with(vec![hollow]);
    let variable_id = VariableId::new("brand").expect("variable id");
    project.variables.insert(
        variable_id.clone(),
        Variable {
            id: variable_id.clone(),
            name: None,
            value: VariableValue::Color(WHITE),
            ext: Default::default(),
        },
    );
    project.variable_bindings.push(LayerVariableBinding {
        composition_id: COMP.to_string(),
        page_id: PAGE.to_string(),
        layer_id: "shape".to_string(),
        property: LayerProperty::ShapeFillColor,
        variable_id,
    });
    assert_clicks_match_picture(&gpu, "ellipse with a bound fill", &project);
}

#[test]
fn pressing_a_transparent_corner_grabs_the_layer_below() {
    let backdrop = shape(
        "backdrop",
        at(120.0, 100.0, [1.0, 1.0], 0.0),
        rect(220.0, 180.0, 0.0),
        ShapeFill::Solid(WHITE),
        None,
    );
    for (geometry, corner) in [
        // Both points are inside the 100x100 layout box and well outside the shape.
        (ellipse(100.0, 100.0), [76.0, 56.0]),
        (rect(100.0, 100.0, 40.0), [74.0, 54.0]),
    ] {
        let badge = shape(
            "badge",
            at(120.0, 100.0, [1.0, 1.0], 0.0),
            geometry,
            ShapeFill::Solid(WHITE),
            None,
        );
        let project = project_with(vec![backdrop.clone(), badge]);
        for (point, expected) in [(corner, "backdrop"), ([120.0, 100.0], "badge")] {
            let mut state = CanvasManipulationState::new();
            let grabbed = state.pointer_down(&project, COMP, page(&project), point);
            assert_eq!(grabbed.as_deref(), Some(expected), "press at {point:?}");
            assert_eq!(state.selected_layer_id(), Some(expected));
        }
    }
}

// --- Inspector Transactions ----------------------------------------------------------------------

fn only_command(tx: Option<Transaction>) -> Command {
    let mut commands = tx.expect("transaction").commands;
    assert_eq!(commands.len(), 1);
    commands.remove(0)
}

#[test]
fn inspector_transform_transaction_keeps_mirrored_scales() {
    for scale in [[-1.0, 1.0], [1.0, -2.5], [-0.05, -64.0], [0.5, 3.0]] {
        let wanted = at(-30.0, 45.0, scale, 15.0);
        let command = only_command(build_inspector_transform_tx(
            COMP,
            PAGE,
            "card",
            wanted,
            "Move".to_string(),
        ));
        let Command::TransformLayer { transform, .. } = command else {
            panic!("unexpected command {command:?}");
        };
        assert_eq!(transform, wanted);
    }
}

#[test]
fn inspector_font_size_transaction_accepts_every_size_the_document_does() {
    let style = TextStyle {
        font_family: "sans-serif".to_string(),
        font_size: 20.0,
        font_weight: 400,
        color: WHITE,
        alignment: TextAlignment::Left,
        max_width: None,
    };
    for (asked, stored) in [
        (4.0, 4.0),
        (404.0, 404.0),
        (MIN_FONT_SIZE, MIN_FONT_SIZE),
        (MAX_FONT_SIZE, MAX_FONT_SIZE),
        (-3.0, MIN_FONT_SIZE),
        (MAX_FONT_SIZE + 4.0, MAX_FONT_SIZE),
    ] {
        let command = only_command(build_inspector_text_font_size_tx(
            COMP,
            PAGE,
            "title",
            "Hello",
            "en",
            style.clone(),
            asked,
            "Font size".to_string(),
        ));
        let Command::UpdateLayer {
            content: Some(LayerKind::Text { style, .. }),
            ..
        } = command
        else {
            panic!("unexpected command {command:?}");
        };
        assert_eq!(style.font_size, stored, "asked for {asked}");
    }
}
