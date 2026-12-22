//! Frozen acceptance tests for Issue #179: filters and transitions keep one alpha contract.
//!
//! A runtime `.wgsl` shader samples straight sRGB RGBA from its input textures and returns
//! premultiplied color. A shader that only does that conversion must therefore leave a layer
//! looking exactly like the same layer without any effect.

use std::fs;

use tempfile::TempDir;
use wgpu::TextureFormat;
use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionShadowStyle, CaptionWordState, ColorRgba, EvaluatedCaptionLayer, EvaluatedCaptionWord,
    EvaluatedFilteredLayer, EvaluatedFrame, EvaluatedImageLayer, EvaluatedLayer,
    EvaluatedShaderPass, EvaluatedShapeLayer, EvaluatedTextLayer, EvaluatedTransitionInput,
    EvaluatedTransitionLayer, EvaluatedVisualSource, ShaderKind, ShaderSource, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment, TextStyle, Transform2D,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, ViewportDrawParams, encode_png_bytes,
};
use zonda_time::Ticks;

const WIDTH: u32 = 240;
const HEIGHT: u32 = 160;
const IMAGE_WIDTH: u32 = 96;
const IMAGE_HEIGHT: u32 = 64;

/// Largest per-channel difference between renders that must look the same.
const TOLERANCE: u8 = 2;

const WHITE: ColorRgba = rgba(1.0, 1.0, 1.0, 1.0);
const BLACK: ColorRgba = rgba(0.0, 0.0, 0.0, 1.0);
const YELLOW: ColorRgba = rgba(1.0, 1.0, 0.0, 1.0);
/// Mid-tone page, so that both darkening and brightening show.
const PAGE: ColorRgba = rgba(0.45, 0.65, 0.8, 1.0);

const UNIFORMS_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Straight sRGB in, premultiplied color out, like every built-in shader.
fn finish(straight: vec4<f32>) -> vec4<f32> {
    let rgb = clamp(straight.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(straight.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb), rgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

const FILTER_BINDINGS_WGSL: &str = r#"
@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;
"#;

const PASS_THROUGH_WGSL: &str = r#"
@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return finish(textureSample(input_tex, input_sampler, uv));
}
"#;

const INVERT_WGSL: &str = r#"
@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    return finish(vec4<f32>(vec3<f32>(1.0) - texel.rgb, texel.a));
}
"#;

const CROSSFADE_WGSL: &str = r#"
@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);
    return finish(mix(from_px, to_px, clamp(params.control.x, 0.0, 1.0)));
}
"#;

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> ColorRgba {
    ColorRgba { r, g, b, a }
}

fn pass(kind: ShaderKind, wgsl: String) -> EvaluatedShaderPass {
    EvaluatedShaderPass {
        binding_id: "fx".to_string(),
        shader_id: "shader".to_string(),
        kind,
        source: ShaderSource::Inline { wgsl },
        expected_sha256: None,
        uniform_params: [[0.0; 4]; 4],
    }
}

fn filter_pass(body: &str) -> EvaluatedShaderPass {
    let wgsl = format!("{UNIFORMS_WGSL}{FILTER_BINDINGS_WGSL}{body}");
    pass(ShaderKind::Filter, wgsl)
}

fn pass_through() -> EvaluatedShaderPass {
    filter_pass(PASS_THROUGH_WGSL)
}

fn invert() -> EvaluatedShaderPass {
    filter_pass(INVERT_WGSL)
}

fn at(x: f32, y: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        ..Transform2D::identity()
    }
}

fn text(color: ColorRgba, opacity: f32, transform: Transform2D) -> EvaluatedVisualSource {
    EvaluatedVisualSource::Text(EvaluatedTextLayer {
        layer_id: "title".to_string(),
        text: "Soft Edges".to_string(),
        language: "en".to_string(),
        style: TextStyle {
            font_family: "Liberation Sans".to_string(),
            font_size: 34.0,
            font_weight: 700,
            color,
            alignment: TextAlignment::Center,
            max_width: None,
        },
        transform,
        opacity,
    })
}

struct CaptionColors {
    text: ColorRgba,
    active: ColorRgba,
    pill: ColorRgba,
    outline: ColorRgba,
    shadow: ColorRgba,
}

fn caption(colors: CaptionColors, opacity: f32, transform: Transform2D) -> EvaluatedVisualSource {
    let words = ["Glow", "Pill"];
    let mut byte_start = 0;
    let words = words
        .iter()
        .enumerate()
        .map(|(word_index, word)| {
            let byte_end = byte_start + word.len();
            let is_active = word_index == 0;
            let evaluated = EvaluatedCaptionWord {
                clip_id: format!("clip-{word_index}"),
                word_index,
                text: (*word).to_string(),
                byte_start,
                byte_end,
                state: if is_active {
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
                color: if is_active {
                    colors.active
                } else {
                    colors.text
                },
                font_weight: 700,
            };
            byte_start = byte_end + 1;
            evaluated
        })
        .collect();
    EvaluatedVisualSource::Caption(EvaluatedCaptionLayer {
        track_id: "captions".to_string(),
        active_clip_id: Some("clip-0".to_string()),
        active_word_index: Some(0),
        full_text: "Glow Pill".to_string(),
        language: "en".to_string(),
        mode: CaptionAnimationMode::WordHighlight,
        font_family: "Liberation Sans".to_string(),
        font_size: 30.0,
        alignment: TextAlignment::Center,
        max_width: None,
        base_color: colors.text,
        active_color: colors.active,
        spoken_color: colors.text,
        background_pill: Some(CaptionPillStyle {
            scope: CaptionPillScope::ActiveWord,
            color: colors.pill,
            padding_x: 10.0,
            padding_y: 8.0,
            corner_radius: 9.0,
        }),
        outline: Some(CaptionOutlineStyle {
            color: colors.outline,
            width_px: 2.0,
        }),
        shadow: Some(CaptionShadowStyle {
            color: colors.shadow,
            offset_x: 5.0,
            offset_y: 6.0,
            blur_px: 3.0,
        }),
        words,
        transform,
        opacity,
    })
}

fn colorful_caption(opacity: f32, transform: Transform2D) -> EvaluatedVisualSource {
    let colors = CaptionColors {
        text: rgba(0.95, 0.96, 0.98, 1.0),
        active: rgba(0.98, 0.8, 0.1, 1.0),
        pill: rgba(0.85, 0.2, 0.3, 0.6),
        outline: rgba(0.1, 0.35, 0.15, 0.8),
        shadow: rgba(0.3, 0.1, 0.55, 0.7),
    };
    caption(colors, opacity, transform)
}

fn shape(
    geometry: ShapeGeometry,
    fill: ColorRgba,
    stroke: Option<(ColorRgba, f32)>,
    opacity: f32,
    transform: Transform2D,
) -> EvaluatedVisualSource {
    EvaluatedVisualSource::Shape(EvaluatedShapeLayer {
        layer_id: "badge".to_string(),
        shape: ShapeLayer {
            geometry,
            fill: ShapeFill::Solid(fill),
            stroke: stroke.map(|(color, width)| ShapeStroke { color, width }),
        },
        transform,
        opacity,
    })
}

const CARD: ShapeGeometry = ShapeGeometry::Rect {
    width: 120.0,
    height: 80.0,
    corner_radius: 22.0,
};
const DISC: ShapeGeometry = ShapeGeometry::Ellipse {
    width: 110.0,
    height: 74.0,
};

fn image(asset: &str, opacity: f32, transform: Transform2D) -> EvaluatedVisualSource {
    EvaluatedVisualSource::Image(EvaluatedImageLayer {
        layer_id: format!("layer-{asset}"),
        media_id: format!("media-{asset}"),
        asset_path: format!("assets/{asset}.png"),
        source_width: IMAGE_WIDTH,
        source_height: IMAGE_HEIGHT,
        transform,
        opacity,
    })
}

fn plain(source: &EvaluatedVisualSource) -> EvaluatedLayer {
    match source.clone() {
        EvaluatedVisualSource::Image(layer) => EvaluatedLayer::Image(layer),
        EvaluatedVisualSource::Video(layer) => EvaluatedLayer::Video(layer),
        EvaluatedVisualSource::Text(layer) => EvaluatedLayer::Text(layer),
        EvaluatedVisualSource::Caption(layer) => EvaluatedLayer::Caption(layer),
        EvaluatedVisualSource::Shape(layer) => EvaluatedLayer::Shape(layer),
    }
}

fn filtered(source: &EvaluatedVisualSource, filters: Vec<EvaluatedShaderPass>) -> EvaluatedLayer {
    EvaluatedLayer::Filtered(Box::new(EvaluatedFilteredLayer {
        source: source.clone(),
        filters,
    }))
}

fn input(
    source: &EvaluatedVisualSource,
    filters: Vec<EvaluatedShaderPass>,
) -> EvaluatedTransitionInput {
    EvaluatedTransitionInput {
        source: source.clone(),
        filters,
    }
}

fn crossfade(
    from: EvaluatedTransitionInput,
    to: EvaluatedTransitionInput,
    progress_bps: u16,
) -> EvaluatedLayer {
    let overlap = Ticks::from_seconds(1).expect("1s");
    let elapsed = Ticks::from_millis(i64::from(progress_bps) / 10).expect("elapsed");
    EvaluatedLayer::Transition(Box::new(EvaluatedTransitionLayer {
        transition_id: "crossfade".to_string(),
        from,
        to,
        shader: pass(
            ShaderKind::Transition,
            format!("{UNIFORMS_WGSL}{CROSSFADE_WGSL}"),
        ),
        overlap_start: Ticks::ZERO,
        overlap_duration: overlap,
        elapsed_ticks: elapsed,
        progress_bps,
        progress: f32::from(progress_bps) / 10_000.0,
    }))
}

/// Writes `assets/<name>.png` from a function of the pixel position.
fn write_image(project: &TempDir, name: &str, pixel: impl Fn(u32, u32) -> [u8; 4]) {
    let assets = project.path().join("assets");
    fs::create_dir_all(&assets).expect("assets dir");
    let pixels = (0..IMAGE_HEIGHT)
        .flat_map(|y| (0..IMAGE_WIDTH).map(move |x| (x, y)))
        .flat_map(|(x, y)| pixel(x, y))
        .collect();
    let buffer = RgbaImageBuffer::new(IMAGE_WIDTH, IMAGE_HEIGHT, pixels).expect("image buffer");
    let png = encode_png_bytes(&buffer).expect("encode image");
    fs::write(assets.join(format!("{name}.png")), png).expect("write image");
}

/// Alpha of an ellipse that fades out over a few pixels and leaves transparent corners.
fn soft_disc_alpha(x: u32, y: u32) -> u8 {
    let dx = (x as f32 + 0.5 - IMAGE_WIDTH as f32 / 2.0) / (IMAGE_WIDTH as f32 / 2.0);
    let dy = (y as f32 + 0.5 - IMAGE_HEIGHT as f32 / 2.0) / (IMAGE_HEIGHT as f32 / 2.0);
    ((0.9 - dx.hypot(dy)) * 6.0 * 255.0).clamp(0.0, 255.0) as u8
}

struct Stage {
    gpu: OffscreenGpu,
    renderer: SceneRenderer,
    project: TempDir,
}

impl Stage {
    fn new() -> Self {
        let project = TempDir::new().expect("project dir");
        // Many colors, and every alpha from clear to opaque.
        write_image(&project, "gradient", |x, y| {
            let [x, y] = [x as u8, y as u8];
            [x * 2 + 40, 255 - y * 3, 60 + y * 2, (x / 2 * 5).max(y)]
        });
        write_image(&project, "gradient-inverted", |x, y| {
            let [x, y] = [x as u8, y as u8];
            [215 - x * 2, y * 3, 195 - y * 2, (x / 2 * 5).max(y)]
        });
        write_image(&project, "magenta-disc", |x, y| {
            [255, 0, 255, soft_disc_alpha(x, y)]
        });
        write_image(&project, "white-disc", |x, y| {
            [255, 255, 255, soft_disc_alpha(x, y)]
        });
        Self {
            gpu: OffscreenGpu::new().expect("offscreen gpu"),
            renderer: SceneRenderer::new(),
            project,
        }
    }

    fn render_with(
        &mut self,
        background: ColorRgba,
        layer: EvaluatedLayer,
        params: &ViewportDrawParams,
    ) -> RgbaImageBuffer {
        let frame = EvaluatedFrame {
            time: Ticks::ZERO,
            composition_id: "comp".to_string(),
            page_id: None,
            canvas_width: WIDTH,
            canvas_height: HEIGHT,
            output_width: WIDTH,
            output_height: HEIGHT,
            background,
            layers: vec![layer],
        };
        self.gpu
            .render_frame_offscreen(&mut self.renderer, self.project.path(), &frame, params)
            .expect("render frame")
    }

    /// Renders one layer over the mid-tone page at the size of the canvas.
    fn render(&mut self, layer: EvaluatedLayer) -> RgbaImageBuffer {
        self.render_with(PAGE, layer, &target(1.0))
    }

    /// Asserts that `source` keeps its look behind one and two pass-through filters, on every
    /// kind of target the export and the desktop viewport use.
    #[track_caller]
    fn assert_filters_keep(&mut self, name: &str, source: &EvaluatedVisualSource) {
        for params in canvas_targets() {
            let expected = self.render_with(PAGE, plain(source), &params);
            assert_visible(name, &expected, PAGE);
            for filters in 1..=2 {
                let layer = filtered(source, vec![pass_through(); filters]);
                let actual = self.render_with(PAGE, layer, &params);
                let what = format!("{name}, {filters} filter(s), {:?}", params.format);
                assert_same(&what, &actual, &expected);
            }
        }
    }

    /// Asserts that a transition shows `source` like the plain layer, as either input and halfway
    /// between two equal inputs.
    #[track_caller]
    fn assert_transitions_keep(&mut self, name: &str, source: &EvaluatedVisualSource) {
        let other = image("gradient", 1.0, at(70.0, 60.0));
        for params in canvas_targets() {
            let expected = self.render_with(PAGE, plain(source), &params);
            assert_visible(name, &expected, PAGE);
            let mut check = |case: &str, layer| {
                let actual = self.render_with(PAGE, layer, &params);
                let what = format!("{name}, {case}, {:?}", params.format);
                assert_same(&what, &actual, &expected);
            };
            let shown = || input(source, Vec::new());
            let hidden = || input(&other, Vec::new());
            check("outgoing at 0%", crossfade(shown(), hidden(), 0));
            check("incoming at 100%", crossfade(hidden(), shown(), 10_000));
            check("both at 50%", crossfade(shown(), shown(), 5_000));
        }
    }
}

/// Params for a target `scale` times the size of the canvas, like a zoomed desktop viewport.
fn target(scale: f32) -> ViewportDrawParams {
    ViewportDrawParams::full_target(
        (WIDTH as f32 * scale) as u32,
        (HEIGHT as f32 * scale) as u32,
        TextureFormat::Bgra8Unorm,
        true,
    )
}

fn canvas_targets() -> [ViewportDrawParams; 3] {
    [
        (TextureFormat::Bgra8Unorm, true),
        (TextureFormat::Rgba16Float, true),
        (TextureFormat::Bgra8UnormSrgb, false),
    ]
    .map(|(format, srgb_blend)| ViewportDrawParams::full_target(WIDTH, HEIGHT, format, srgb_blend))
}

fn to_u8(color: ColorRgba) -> [u8; 4] {
    [color.r, color.g, color.b, color.a].map(|channel| (channel * 255.0).round() as u8)
}

fn pixels(image: &RgbaImageBuffer) -> &[[u8; 4]] {
    image.pixels.as_chunks::<4>().0
}

fn delta(a: [u8; 4], b: [u8; 4]) -> u8 {
    let channels = a.iter().zip(&b);
    channels.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
}

/// Guards against a comparison that passes only because nothing was drawn.
#[track_caller]
fn assert_visible(what: &str, image: &RgbaImageBuffer, page: ColorRgba) {
    let page = to_u8(page);
    let drawn = pixels(image).iter().filter(|px| delta(**px, page) > 20);
    let drawn = drawn.count();
    assert!(drawn > 200, "{what}: only {drawn} pixels were drawn");
}

#[track_caller]
fn assert_same(what: &str, actual: &RgbaImageBuffer, expected: &RgbaImageBuffer) {
    assert_same_where(what, actual, expected, |_, _| true);
}

/// Compares the pixels that `include` selects and reports the worst one.
#[track_caller]
fn assert_same_where(
    what: &str,
    actual: &RgbaImageBuffer,
    expected: &RgbaImageBuffer,
    include: impl Fn(usize, usize) -> bool,
) {
    assert_eq!(
        (actual.width, actual.height),
        (expected.width, expected.height)
    );
    let width = actual.width as usize;
    let differing: Vec<_> = pixels(actual)
        .iter()
        .zip(pixels(expected))
        .enumerate()
        .map(|(index, (a, b))| (delta(*a, *b), (index % width, index / width), *a, *b))
        .filter(|(delta, (x, y), ..)| *delta > TOLERANCE && include(*x, *y))
        .collect();
    if let Some((delta, position, actual, expected)) = differing.iter().max_by_key(|d| d.0) {
        panic!(
            "{what}: {} pixels differ by more than {TOLERANCE}; worst is {delta} at {position:?}, \
             got {actual:?} instead of {expected:?}",
            differing.len()
        );
    }
}

#[test]
fn pass_through_filters_keep_text() {
    let mut stage = Stage::new();
    let color = rgba(0.9, 0.35, 0.1, 1.0);
    let solid = text(color, 1.0, at(120.0, 80.0));
    stage.assert_filters_keep("opaque text", &solid);
    let faded = text(rgba(0.2, 0.1, 0.6, 0.7), 0.6, at(121.3, 78.6));
    stage.assert_filters_keep("translucent text", &faded);
}

#[test]
fn pass_through_filters_keep_captions_with_pill_outline_and_shadow() {
    let mut stage = Stage::new();
    let solid = colorful_caption(1.0, at(120.0, 80.0));
    stage.assert_filters_keep("caption", &solid);
    let faded = colorful_caption(0.55, at(118.4, 82.7));
    stage.assert_filters_keep("faded caption", &faded);
}

#[test]
fn pass_through_filters_keep_shapes() {
    let mut stage = Stage::new();
    let fill = rgba(0.95, 0.45, 0.1, 0.5);
    let stroke = Some((rgba(0.1, 0.3, 0.9, 0.7), 8.0));
    let card = shape(CARD, fill, stroke, 1.0, at(120.0, 80.0));
    stage.assert_filters_keep("translucent card", &card);
    let disc = shape(DISC, rgba(0.9, 0.2, 0.3, 1.0), None, 1.0, at(120.0, 80.0));
    stage.assert_filters_keep("opaque ellipse", &disc);
    let faded = shape(DISC, fill, stroke, 0.6, at(121.0, 79.0));
    stage.assert_filters_keep("faded ellipse", &faded);
}

#[test]
fn pass_through_filters_keep_transparent_images() {
    let mut stage = Stage::new();
    let opaque = image("gradient", 1.0, at(120.0, 80.0));
    stage.assert_filters_keep("transparent image", &opaque);
    let faded = image("gradient", 0.6, at(120.0, 80.0));
    stage.assert_filters_keep("faded transparent image", &faded);
}

/// A filter that works on the color, not only on the alpha, proves that the input is straight:
/// inverting a premultiplied texel gives another color.
#[test]
fn an_inverting_filter_draws_the_inverted_color_at_any_alpha() {
    let mut stage = Stage::new();
    let center = at(120.0, 80.0);
    let color = rgba(0.9, 0.35, 0.1, 0.5);
    let inverted = rgba(0.1, 0.65, 0.9, 0.5);
    let cases = [
        (
            "shape",
            shape(CARD, color, Some((inverted, 6.0)), 0.8, center),
            shape(CARD, inverted, Some((color, 6.0)), 0.8, center),
        ),
        (
            "text",
            text(color, 0.8, center),
            text(inverted, 0.8, center),
        ),
        (
            "image",
            image("gradient", 0.8, center),
            image("gradient-inverted", 0.8, center),
        ),
    ];
    for (name, source, inverted) in &cases {
        let original = stage.render(plain(source));
        let expected = stage.render(plain(inverted));
        assert_visible(name, &expected, PAGE);
        let once = stage.render(filtered(source, vec![invert()]));
        assert_same(&format!("{name} inverted once"), &once, &expected);
        let twice = stage.render(filtered(source, vec![invert(), invert()]));
        assert_same(&format!("{name} inverted twice"), &twice, &original);
        let other = input(&cases[0].1, Vec::new());
        let transition = crossfade(input(source, vec![invert()]), other, 0);
        let actual = stage.render(transition);
        assert_same(
            &format!("{name} inverted in transition"),
            &actual,
            &expected,
        );
    }
}

#[test]
fn pass_through_filters_keep_scaled_and_fractionally_placed_layers() {
    let mut stage = Stage::new();
    let placements = [
        at(120.4, 79.7),
        Transform2D {
            scale_x: 1.7,
            scale_y: 1.4,
            ..at(120.0, 80.0)
        },
        Transform2D {
            rotation_deg: 20.0,
            ..at(119.5, 80.25)
        },
    ];
    for placement in placements {
        for source in [
            text(YELLOW, 0.8, placement),
            image("magenta-disc", 0.8, placement),
        ] {
            for scale in [1.0, 2.5, 0.75] {
                let expected = stage.render_with(PAGE, plain(&source), &target(scale));
                assert_visible("scaled layer", &expected, PAGE);
                for filters in 1..=2 {
                    let layer = filtered(&source, vec![pass_through(); filters]);
                    let actual = stage.render_with(PAGE, layer, &target(scale));
                    let what = format!("{filters} filter(s) at zoom {scale}, {source:?}");
                    assert_same(&what, &actual, &expected);
                }
            }
        }
    }
}

/// White layers on a white page stay invisible. Any darker pixel is an edge that was multiplied
/// by its alpha twice, or blended with the black of transparent neighbors.
#[test]
fn effects_leave_no_dark_fringe_around_edges() {
    let mut stage = Stage::new();
    let placements = [
        at(120.0, 80.0),
        at(120.4, 79.7),
        Transform2D {
            scale_x: 1.6,
            scale_y: 1.6,
            rotation_deg: 15.0,
            ..at(120.0, 80.0)
        },
    ];
    for placement in placements {
        let sources = [
            text(WHITE, 1.0, placement),
            shape(CARD, WHITE, None, 0.9, placement),
            shape(DISC, WHITE, Some((WHITE, 7.0)), 1.0, placement),
            image("white-disc", 1.0, placement),
        ];
        for source in &sources {
            let shown = || input(source, Vec::new());
            let layers = [
                ("one filter", filtered(source, vec![pass_through()])),
                ("two filters", filtered(source, vec![pass_through(); 2])),
                ("transition", crossfade(shown(), shown(), 0)),
                (
                    "transition of a filtered layer",
                    crossfade(input(source, vec![pass_through()]), shown(), 0),
                ),
            ];
            for (effect, layer) in layers {
                for scale in [1.0, 2.5, 0.5] {
                    let what = format!("{effect} at zoom {scale}, {source:?}");
                    let on_black = stage.render_with(BLACK, layer.clone(), &target(scale));
                    assert_visible(&what, &on_black, BLACK);
                    let on_white = stage.render_with(WHITE, layer.clone(), &target(scale));
                    let darkest = pixels(&on_white).iter().flatten().min();
                    let darkest = darkest.expect("pixels");
                    assert!(
                        *darkest >= 255 - TOLERANCE,
                        "{what}: dark fringe down to {darkest}"
                    );
                }
            }
        }
    }
}

#[test]
fn effects_never_darken_the_edges_of_a_scaled_caption() {
    let mut stage = Stage::new();
    let placement = Transform2D {
        scale_x: 1.5,
        scale_y: 1.5,
        ..at(120.4, 79.7)
    };
    let source = caption(
        CaptionColors {
            text: WHITE,
            active: WHITE,
            pill: rgba(1.0, 1.0, 1.0, 0.8),
            outline: WHITE,
            shadow: WHITE,
        },
        1.0,
        placement,
    );
    let shown = || input(&source, Vec::new());
    let layers = [
        ("one filter", filtered(&source, vec![pass_through()])),
        ("two filters", filtered(&source, vec![pass_through(); 2])),
        ("transition", crossfade(shown(), shown(), 0)),
    ];
    let expected = stage.render_with(WHITE, plain(&source), &target(1.0));
    for (effect, layer) in layers {
        let on_black = stage.render_with(BLACK, layer.clone(), &target(1.0));
        assert_visible(effect, &on_black, BLACK);
        let actual = stage.render_with(WHITE, layer, &target(1.0));
        let actual = pixels(&actual).iter().flatten();
        let darkened = actual
            .zip(pixels(&expected).iter().flatten())
            .map(|(actual, expected)| expected.saturating_sub(*actual))
            .max();
        let darkened = darkened.expect("pixels");
        assert!(
            darkened <= TOLERANCE,
            "{effect}: an edge is {darkened} levels darker than in the plain caption"
        );
    }
}

/// Edges of a zoomed shape are resampled, so only the flat areas can match exactly.
#[test]
fn effects_keep_the_flat_areas_of_a_zoomed_translucent_shape() {
    let mut stage = Stage::new();
    let fill = rgba(0.95, 0.45, 0.1, 0.5);
    let stroke = Some((rgba(0.1, 0.3, 0.9, 0.7), 12.0));
    let source = shape(CARD, fill, stroke, 0.8, at(120.4, 79.7));
    let shown = || input(&source, Vec::new());
    let params = target(2.5);
    let expected = stage.render_with(PAGE, plain(&source), &params);
    let (width, height) = (expected.width as usize, expected.height as usize);
    let is_flat = |x: usize, y: usize| {
        let center = pixels(&expected)[y * width + x];
        (y.saturating_sub(5)..=(y + 5).min(height - 1)).all(|ny| {
            (x.saturating_sub(5)..=(x + 5).min(width - 1))
                .all(|nx| delta(pixels(&expected)[ny * width + nx], center) <= 1)
        })
    };
    for (effect, layer) in [
        ("one filter", filtered(&source, vec![pass_through()])),
        ("two filters", filtered(&source, vec![pass_through(); 2])),
        ("transition", crossfade(shown(), shown(), 0)),
    ] {
        let actual = stage.render_with(PAGE, layer, &params);
        assert_same_where(effect, &actual, &expected, is_flat);
    }
}

#[test]
fn transitions_keep_translucent_images_and_shapes() {
    let mut stage = Stage::new();
    let turned = Transform2D {
        scale_x: 1.4,
        scale_y: 0.9,
        rotation_deg: 25.0,
        ..at(118.3, 83.6)
    };
    let fill = rgba(0.95, 0.45, 0.1, 0.5);
    let stroke = Some((rgba(0.1, 0.3, 0.9, 0.7), 8.0));
    for (name, opacity, placement) in [
        ("placed", 1.0, at(120.0, 80.0)),
        ("faded and turned", 0.6, turned),
    ] {
        let source = image("gradient", opacity, placement);
        stage.assert_transitions_keep(&format!("{name} image"), &source);
        let source = shape(CARD, fill, stroke, opacity, placement);
        stage.assert_transitions_keep(&format!("{name} card"), &source);
        let source = shape(DISC, fill, None, opacity, placement);
        stage.assert_transitions_keep(&format!("{name} ellipse"), &source);
    }
}

#[test]
fn transitions_draw_text_like_the_plain_layer() {
    let mut stage = Stage::new();
    let color = rgba(0.9, 0.35, 0.1, 1.0);
    let solid = text(color, 1.0, at(120.0, 80.0));
    stage.assert_transitions_keep("text", &solid);
    let turned = Transform2D {
        scale_x: 1.3,
        scale_y: 1.1,
        rotation_deg: -12.0,
        ..at(110.5, 90.25)
    };
    let faded = text(rgba(0.2, 0.1, 0.6, 0.8), 0.6, turned);
    stage.assert_transitions_keep("faded and turned text", &faded);
}

#[test]
fn transitions_draw_captions_like_the_plain_layer() {
    let mut stage = Stage::new();
    let solid = colorful_caption(1.0, at(120.0, 80.0));
    stage.assert_transitions_keep("caption", &solid);
    let turned = Transform2D {
        scale_x: 1.2,
        scale_y: 1.2,
        rotation_deg: 10.0,
        ..at(118.4, 82.7)
    };
    let faded = colorful_caption(0.55, turned);
    stage.assert_transitions_keep("faded and turned caption", &faded);
}

#[test]
fn a_transition_between_text_and_caption_shows_both() {
    let mut stage = Stage::new();
    let from = text(BLACK, 1.0, at(120.0, 40.0));
    let to = colorful_caption(1.0, at(120.0, 115.0));
    let halfway = crossfade(input(&from, Vec::new()), input(&to, Vec::new()), 5_000);
    let halfway = stage.render(halfway);
    let page = to_u8(PAGE);
    let top_half = (WIDTH * HEIGHT / 2) as usize;
    let drawn = |pixels: &[[u8; 4]]| pixels.iter().filter(|px| delta(**px, page) > 20).count();
    let (top, bottom) = pixels(&halfway).split_at(top_half);
    let (top, bottom) = (drawn(top), drawn(bottom));
    assert!(top > 200, "outgoing text is missing: {top} pixels");
    assert!(bottom > 200, "incoming caption is missing: {bottom} pixels");
}

#[test]
fn a_transition_input_without_glyphs_draws_nothing() {
    let mut stage = Stage::new();
    let EvaluatedVisualSource::Text(mut empty) = text(BLACK, 1.0, at(120.0, 80.0)) else {
        unreachable!("text makes a text source")
    };
    empty.text = String::new();
    let empty = EvaluatedVisualSource::Text(empty);
    let shown = || input(&empty, Vec::new());
    let actual = stage.render(crossfade(shown(), shown(), 5_000));
    let page = to_u8(PAGE);
    assert!(pixels(&actual).iter().all(|px| delta(*px, page) <= 1));
}

#[test]
fn filtered_transition_inputs_keep_their_look() {
    let mut stage = Stage::new();
    let fill = rgba(0.95, 0.45, 0.1, 0.5);
    let stroke = Some((rgba(0.1, 0.3, 0.9, 0.7), 8.0));
    let center = at(120.0, 80.0);
    let sources = [
        ("image", image("gradient", 0.7, center)),
        ("shape", shape(CARD, fill, stroke, 0.7, center)),
        ("text", text(BLACK, 0.7, center)),
        ("caption", colorful_caption(0.7, center)),
    ];
    for (name, source) in &sources {
        let expected = stage.render(plain(source));
        assert_visible(name, &expected, PAGE);
        for filters in 1..=2 {
            let shown = || input(source, vec![pass_through(); filters]);
            let actual = stage.render(crossfade(shown(), shown(), 0));
            let what = format!("{name} with {filters} filter(s) of its own");
            assert_same(&what, &actual, &expected);
        }
    }
}
