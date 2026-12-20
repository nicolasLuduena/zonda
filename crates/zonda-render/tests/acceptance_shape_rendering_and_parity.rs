use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, EvaluatedScene,
    EvaluatedShapeLayer, ExportFormat, GradientStop, Layer, LayerKind, Page, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, TimedShapeLayer, Timeline, Transform2D, Variable,
    VariableId, VariableValue, eval, eval_deliverable, init_project_in_dir, save_project_dir,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, ViewportDrawParams, compare_rgba_images,
    decode_png_bytes, inspect_pdf_bytes, shape_wgsl_source, validate_shape_wgsl,
};
use zonda_time::{FrameRate, Ticks};

fn pixel_at(img: &RgbaImageBuffer, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * img.width + x) * 4) as usize;
    [
        img.pixels[idx],
        img.pixels[idx + 1],
        img.pixels[idx + 2],
        img.pixels[idx + 3],
    ]
}

fn color_dist(a: [u8; 4], b: [u8; 4]) -> u16 {
    u16::from(a[0].abs_diff(b[0]))
        + u16::from(a[1].abs_diff(b[1]))
        + u16::from(a[2].abs_diff(b[2]))
        + u16::from(a[3].abs_diff(b[3]))
}

fn build_shape_showcase_scene(tmp: &TempDir, name: &str) -> (PathBuf, EvaluatedScene) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "B1 Shape Showcase", "2026-12-20T12:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-showcase".to_string(),
        Composition {
            id: "comp-showcase".to_string(),
            name: "Shape Showcase".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: vec![
                        // 1. Rounded rectangle card on left-top with solid fill + white stroke.
                        Layer {
                            id: "shape-rounded-rect".to_string(),
                            name: "Rounded Card".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 90.0,
                                y: 70.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Rect {
                                    width: 120.0,
                                    height: 80.0,
                                    corner_radius: 24.0,
                                },
                                fill: ShapeFill::Solid(ColorRgba::from_u8(230, 80, 60, 255)),
                                stroke: Some(ShapeStroke {
                                    color: ColorRgba::from_u8(250, 250, 255, 255),
                                    width: 4.0,
                                }),
                            }),
                        },
                        // 2. Linear-gradient rectangle on right-top (0 deg: red left -> blue right).
                        Layer {
                            id: "shape-gradient-rect".to_string(),
                            name: "Gradient Card".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 240.0,
                                y: 70.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Rect {
                                    width: 120.0,
                                    height: 80.0,
                                    corner_radius: 8.0,
                                },
                                fill: ShapeFill::LinearGradient {
                                    angle_deg: 0.0,
                                    stops: vec![
                                        GradientStop {
                                            offset: 0.0,
                                            color: ColorRgba::from_u8(240, 40, 40, 255),
                                        },
                                        GradientStop {
                                            offset: 1.0,
                                            color: ColorRgba::from_u8(40, 80, 240, 255),
                                        },
                                    ],
                                },
                                stroke: None,
                            }),
                        },
                        // 3. Ellipse on left-bottom with semi-transparent green fill + amber stroke.
                        Layer {
                            id: "shape-ellipse".to_string(),
                            name: "Ellipse".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.85,
                            transform: Transform2D {
                                x: 90.0,
                                y: 175.0,
                                scale_x: 1.1,
                                scale_y: 0.9,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Ellipse {
                                    width: 100.0,
                                    height: 80.0,
                                },
                                fill: ShapeFill::Solid(ColorRgba::from_u8(40, 210, 120, 255)),
                                stroke: Some(ShapeStroke {
                                    color: ColorRgba::from_u8(231, 164, 59, 255),
                                    width: 3.0,
                                }),
                            }),
                        },
                        // 4. Rotated diagonal Line on right-bottom.
                        Layer {
                            id: "shape-line".to_string(),
                            name: "Accent Line".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 240.0,
                                y: 175.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 20.0,
                            },
                            content: LayerKind::Shape(ShapeLayer {
                                geometry: ShapeGeometry::Line { x2: 110.0, y2: 0.0 },
                                fill: ShapeFill::None,
                                stroke: Some(ShapeStroke {
                                    color: ColorRgba::from_u8(255, 225, 80, 255),
                                    width: 6.0,
                                }),
                            }),
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-showcase".to_string(),
        Deliverable {
            id: "deliv-showcase".to_string(),
            name: "Showcase PNG".to_string(),
            composition_id: "comp-showcase".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save showcase project");
    let scene = eval_deliverable(&project, "deliv-showcase").expect("eval showcase");
    (canonical_dir, scene)
}

#[test]
fn shape_wgsl_shader_passes_naga_validation() {
    let source = shape_wgsl_source();
    assert!(
        !source.trim().is_empty(),
        "shape WGSL source must be non-empty"
    );
    validate_shape_wgsl().expect("analytic SDF shape WGSL must pass naga parse and validation");
}

#[test]
fn analytic_sdf_shapes_render_with_aa_gradients_strokes_transforms_and_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, scene) = build_shape_showcase_scene(&tmp, "shape-parity");
    let bg = [16u8, 20, 28, 255];

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. Same-process, same-format exact determinism across PNG exports.
    let out1 = project_dir.join("exports").join("shapes_1.png");
    let out2 = project_dir.join("exports").join("shapes_2.png");
    let img1 = gpu
        .export_scene_png(&mut renderer, &project_dir, &scene, &out1)
        .expect("export shapes_1.png");
    let img2 = gpu
        .export_scene_png(&mut renderer, &project_dir, &scene, &out2)
        .expect("export shapes_2.png");
    assert_eq!(
        img1.pixels, img2.pixels,
        "same-process same-format Shape renders must be pixel-identical"
    );
    let png1 = fs::read(&out1).expect("read png1");
    let png2 = fs::read(&out2).expect("read png2");
    assert_eq!(png1, png2, "exported Shape PNG files must be byte-identical");
    assert_eq!(decode_png_bytes(&png1).expect("decode png1"), img1);

    // 2. Verify geometric accuracy of each primitive:
    // 2a. Rounded rect center (90, 70) is solid coral red [230, 80, 60];
    //     unrounded outer corner (31, 31) is background because corner_radius = 24 cuts it off!
    let rect_center = pixel_at(&img1, 90, 70);
    assert!(
        color_dist(rect_center, [230, 80, 60, 255]) <= 8,
        "rounded rect center must match solid fill, got {rect_center:?}"
    );
    let rect_cut_corner = pixel_at(&img1, 32, 32);
    assert!(
        color_dist(rect_cut_corner, bg) <= 6,
        "rounded rect corner outside radius=24 arc must show background, got {rect_cut_corner:?}"
    );
    // Stroke ring along top edge (x=90, y=30) must be bright white-ish stroke color.
    let rect_stroke = pixel_at(&img1, 90, 30);
    assert!(
        rect_stroke[0] > 200 && rect_stroke[1] > 200 && rect_stroke[2] > 200,
        "rounded rect stroke edge must show white stroke, got {rect_stroke:?}"
    );
    // Anti-aliasing check: curved corner region [30..58, 30..58] must contain intermediate blended pixels.
    let mut aa_pixels = 0usize;
    for y in 30..58 {
        for x in 30..58 {
            let px = pixel_at(&img1, x, y);
            let near_bg = color_dist(px, bg) <= 8;
            let near_fill = color_dist(px, [230, 80, 60, 255]) <= 12;
            let near_stroke = color_dist(px, [250, 250, 255, 255]) <= 12;
            if !near_bg && !near_fill && !near_stroke {
                aa_pixels += 1;
            }
        }
    }
    assert!(
        aa_pixels >= 8,
        "analytic SDF rounded corner must produce smooth anti-aliased edge pixels, found {aa_pixels}"
    );

    // 2b. Linear gradient rect (center 240, 70; width 120): left side red > blue, right side blue > red.
    let grad_left = pixel_at(&img1, 195, 70);
    let grad_mid = pixel_at(&img1, 240, 70);
    let grad_right = pixel_at(&img1, 285, 70);
    assert!(
        grad_left[0] > grad_left[2] + 80,
        "left side of 0° red->blue linear gradient must be red-dominant, got {grad_left:?}"
    );
    assert!(
        grad_right[2] > grad_right[0] + 80,
        "right side of 0° red->blue linear gradient must be blue-dominant, got {grad_right:?}"
    );
    assert!(
        grad_mid[0] > 80 && grad_mid[2] > 80,
        "midpoint of red->blue linear gradient must blend both stops, got {grad_mid:?}"
    );

    // Rotating gradient angle to 90° changes the rendered gradient pixels.
    let mut vert_scene = scene.clone();
    if let EvaluatedLayer::Shape(s) = &mut vert_scene.layers[1]
        && let ShapeFill::LinearGradient { angle_deg, .. } = &mut s.shape.fill
    {
        *angle_deg = 90.0;
    }
    let vert_img = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &vert_scene,
            &ViewportDrawParams::full_target(320, 240, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("render 90 deg gradient");
    let grad_top = pixel_at(&vert_img, 240, 42);
    let grad_bottom = pixel_at(&vert_img, 240, 98);
    assert!(
        grad_top[0] > grad_top[2] + 60 && grad_bottom[2] > grad_bottom[0] + 60,
        "90° linear gradient must run top-to-bottom: top={grad_top:?}, bottom={grad_bottom:?}"
    );

    // 2c. Ellipse center (90, 175) is green-dominant (blended at 0.85 opacity); AABB corner (38, 138) is bg.
    let ellipse_center = pixel_at(&img1, 90, 175);
    assert!(
        ellipse_center[1] > ellipse_center[0] + 80 && ellipse_center[1] > ellipse_center[2] + 40,
        "ellipse center must be green-dominant, got {ellipse_center:?}"
    );
    let ellipse_outside_corner = pixel_at(&img1, 38, 138);
    assert!(
        color_dist(ellipse_outside_corner, bg) <= 6,
        "point outside ellipse curve inside AABB must show background, got {ellipse_outside_corner:?}"
    );

    // 2d. Line center (240, 175) is bright yellow stroke, while point far off-line (240, 150) is bg.
    let line_center = pixel_at(&img1, 240, 175);
    assert!(
        line_center[0] > 200 && line_center[1] > 180 && line_center[2] < 120,
        "line center must show yellow stroke, got {line_center:?}"
    );
    let off_line = pixel_at(&img1, 240, 145);
    assert!(
        color_dist(off_line, bg) <= 6,
        "point away from line must show background, got {off_line:?}"
    );

    // 3. Cross-format live-viewport parity:
    //    - sRGB-blended path: isolated Rgba16Float (srgb_blend=true) vs canonical Bgra8Unorm (srgb_blend=true).
    //    - Linear-blended path: Bgra8UnormSrgb (srgb_blend=false) vs Rgba16Float (srgb_blend=false),
    //      plus exact sRGB transfer-function parity on opaque interior pixels against canonical.
    let canonical = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(320, 240, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("render canonical Bgra8Unorm");

    let live_f16_isolated = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams {
                rect: [48.0, 24.0, 320.0, 240.0],
                origin: [48.0, 24.0],
                size: [320, 240],
                scissor: [0, 0, 320, 240],
                format: wgpu::TextureFormat::Rgba16Float,
                srgb_blend: true,
                opacity: 1.0,
            },
        )
        .expect("render isolated Rgba16Float");

    let live_f16_linear = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(320, 240, wgpu::TextureFormat::Rgba16Float, false),
        )
        .expect("render linear Rgba16Float");

    let live_srgb = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(320, 240, wgpu::TextureFormat::Bgra8UnormSrgb, false),
        )
        .expect("render Bgra8UnormSrgb");

    let f16_metrics = compare_rgba_images(&canonical, &live_f16_isolated).expect("compare f16");
    assert!(
        f16_metrics.max_channel_delta <= 2 || f16_metrics.psnr_db >= 45.0,
        "Shape parity failed between Bgra8Unorm and isolated Rgba16Float: {f16_metrics:?}"
    );

    let linear_metrics =
        compare_rgba_images(&live_f16_linear, &live_srgb).expect("compare linear f16 vs srgb");
    assert!(
        linear_metrics.max_channel_delta <= 2 || linear_metrics.psnr_db >= 45.0,
        "Shape linear-blend parity failed between Rgba16Float and Bgra8UnormSrgb: {linear_metrics:?}"
    );

    for (x, y, label) in [
        (90, 70, "opaque rounded rect center"),
        (195, 70, "opaque gradient left"),
        (285, 70, "opaque gradient right"),
    ] {
        let can_px = pixel_at(&canonical, x, y);
        let srgb_px = pixel_at(&live_srgb, x, y);
        let max_d = (0..4)
            .map(|c| can_px[c].abs_diff(srgb_px[c]))
            .max()
            .unwrap_or(0);
        assert!(
            max_d <= 2,
            "opaque interior {label} must match between Bgra8Unorm and Bgra8UnormSrgb within 2/255: canonical={can_px:?}, srgb={srgb_px:?}"
        );
    }

    // 4. PDF offscreen export succeeds with Shape scene.
    let pdf_report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            std::slice::from_ref(&scene),
            ExportFormat::Pdf,
            "shapes_export",
        )
        .expect("export shapes pdf");
    assert_eq!(pdf_report.output_paths.len(), 1);
    let pdf_bytes = fs::read(&pdf_report.output_paths[0]).expect("read pdf");
    let pdf_info = inspect_pdf_bytes(&pdf_bytes).expect("inspect pdf");
    assert_eq!(pdf_info.pages.len(), 1);
    assert_eq!(
        compare_rgba_images(&canonical, &pdf_report.rendered_pages[0])
            .expect("compare pdf page")
            .max_channel_delta,
        0
    );
}

#[test]
fn timed_frame_with_evaluated_shape_renders_offscreen_deterministically() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("timed-shape-render");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Timed Shape Render", "2026-12-20T12:10:00Z")
            .expect("init project");

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_sec = Ticks::from_seconds(2).expect("2s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Comp".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 240,
                    height: 160,
                    background: ColorRgba::from_u8(10, 14, 22, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_sec,
                    tracks: Vec::new(),
                },
            },
        },
    );

    let var_id = VariableId::new("color.timed_banner").expect("var id");
    project.variables.insert(
        var_id.clone(),
        Variable {
            id: var_id.clone(),
            name: None,
            value: VariableValue::Color(ColorRgba::from_u8(231, 164, 59, 255)),
            ext: BTreeMap::new(),
        },
    );

    project
        .add_timed_shape(
            "comp-timed",
            TimedShapeLayer {
                id: "ts-card".to_string(),
                name: "Banner".to_string(),
                timeline_in: Ticks::ZERO,
                duration: one_sec,
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 120.0,
                    y: 80.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                shape: ShapeLayer {
                    geometry: ShapeGeometry::Rect {
                        width: 140.0,
                        height: 60.0,
                        corner_radius: 12.0,
                    },
                    fill: ShapeFill::Solid(ColorRgba::from_u8(0, 0, 0, 255)),
                    stroke: None,
                },
                fill_variable: Some(var_id),
                stroke_variable: None,
            },
        )
        .expect("add timed shape");

    save_project_dir(&canonical_dir, &project).expect("save timed project");

    let active_frame = eval(&project, "comp-timed", Ticks::ZERO).expect("eval t=0");
    let inactive_frame = eval(&project, "comp-timed", one_sec).expect("eval t=1s");

    let gpu = OffscreenGpu::new().expect("init gpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(240, 160, wgpu::TextureFormat::Bgra8Unorm, true);

    let img_active_a = gpu
        .render_frame_offscreen(&mut renderer, &canonical_dir, &active_frame, &params)
        .expect("render active frame a");
    let img_active_b = gpu
        .render_frame_offscreen(&mut renderer, &canonical_dir, &active_frame, &params)
        .expect("render active frame b");
    assert_eq!(img_active_a.pixels, img_active_b.pixels);

    let center_active = pixel_at(&img_active_a, 120, 80);
    assert!(
        color_dist(center_active, [231, 164, 59, 255]) <= 8,
        "timed shape must render resolved Variable fill color at center, got {center_active:?}"
    );

    let img_inactive = gpu
        .render_frame_offscreen(&mut renderer, &canonical_dir, &inactive_frame, &params)
        .expect("render inactive frame");
    let center_inactive = pixel_at(&img_inactive, 120, 80);
    assert!(
        color_dist(center_inactive, [10, 14, 22, 255]) <= 4,
        "inactive timed shape tick must render pure background, got {center_inactive:?}"
    );
}

#[test]
fn adversarial_renderer_rejects_malformed_evaluated_shape_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(128, 128, wgpu::TextureFormat::Bgra8Unorm, true);

    let make_scene = |shape: ShapeLayer, transform: Transform2D, opacity: f32| EvaluatedScene {
        time_ticks: 0,
        composition_id: "adv-shape".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 128,
        canvas_height: 128,
        output_width: 128,
        output_height: 128,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Shape(EvaluatedShapeLayer {
            layer_id: "bad-shape".to_string(),
            shape,
            transform,
            opacity,
        })],
    };

    let bad_scenes = [
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: f32::NAN,
                    height: 40.0,
                    corner_radius: 0.0,
                },
                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                stroke: None,
            },
            Transform2D::identity(),
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 40.0,
                    height: 40.0,
                    corner_radius: -5.0,
                },
                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                stroke: None,
            },
            Transform2D::identity(),
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Line { x2: 0.0, y2: 0.0 },
                fill: ShapeFill::None,
                stroke: Some(ShapeStroke {
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    width: 2.0,
                }),
            },
            Transform2D::identity(),
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Ellipse {
                    width: 40.0,
                    height: 40.0,
                },
                fill: ShapeFill::LinearGradient {
                    angle_deg: 0.0,
                    stops: vec![GradientStop {
                        offset: 0.0,
                        color: ColorRgba::from_u8(255, 0, 0, 255),
                    }],
                },
                stroke: None,
            },
            Transform2D::identity(),
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 40.0,
                    height: 40.0,
                    corner_radius: 0.0,
                },
                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                stroke: Some(ShapeStroke {
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    width: -2.0,
                }),
            },
            Transform2D::identity(),
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 40.0,
                    height: 40.0,
                    corner_radius: 0.0,
                },
                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                stroke: None,
            },
            Transform2D {
                x: f32::INFINITY,
                y: 64.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            1.0,
        ),
        make_scene(
            ShapeLayer {
                geometry: ShapeGeometry::Rect {
                    width: 40.0,
                    height: 40.0,
                    corner_radius: 0.0,
                },
                fill: ShapeFill::Solid(ColorRgba::from_u8(255, 255, 255, 255)),
                stroke: None,
            },
            Transform2D::identity(),
            1.5,
        ),
    ];

    for (idx, bad_scene) in bad_scenes.iter().enumerate() {
        let res = gpu.render_scene_offscreen(&mut renderer, tmp.path(), bad_scene, &params);
        assert!(
            res.is_err(),
            "malformed evaluated shape case #{idx} must fail cleanly without panicking"
        );
    }
}
