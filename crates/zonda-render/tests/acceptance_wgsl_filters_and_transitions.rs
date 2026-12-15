use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AppliedShaderEffectsExt, Clip, ClipTransitionBinding, ColorRgba, Composition, CompositionKind,
    DocError, EvaluatedFrame, EvaluatedLayer, EvaluatedShaderPass, EvaluatedVisualSource, Layer,
    LayerKind, MAX_WGSL_NESTING_DEPTH, MAX_WGSL_SHADER_BYTES, MediaStorage, Page, Project,
    ShaderAsset, ShaderFilterBinding, ShaderKind, ShaderParamSpec, ShaderParamValue, ShaderSource,
    Timeline, Track, TrackKind, Transform2D, eval, eval_static_composition, import_image_copy,
    init_project_in_dir, save_project_dir, sha256_bytes, write_shader_effects_ext,
};
use zonda_render::{
    DeviceKey, OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    Yuv420pPlaneData, YuvColorRange, YuvColorSpace, compare_rgba_images, decode_png_bytes,
    encode_png_bytes, validate_runtime_wgsl, yuv_layer_cache_key,
};
use zonda_time::{FrameRate, Rational, Ticks};

const COLOR_GRADE_FILTER_WGSL: &str = r#"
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

@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let brightness = params.p1.x;
    let contrast = params.p1.y;
    let saturation = params.p1.z;
    let tint_strength = clamp(params.p1.w, 0.0, 1.0);

    var rgb = texel.rgb + vec3<f32>(brightness);
    rgb = (rgb - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, saturation);
    rgb = mix(rgb, rgb * params.p0.rgb, tint_strength);
    let rgb_srgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

const WIPE_TRANSITION_WGSL: &str = r#"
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

@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let softness = clamp(params.p0.x, 0.0, 0.5);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);

    var mask: f32;
    if progress <= 0.0 {
        mask = 0.0;
    } else if progress >= 1.0 {
        mask = 1.0;
    } else if softness <= 0.0001 {
        mask = select(0.0, 1.0, uv.x <= progress);
    } else {
        mask = 1.0 - smoothstep(progress - softness, progress + softness, uv.x);
    }

    let rgb_srgb = clamp(mix(from_px.rgb, to_px.rgb, mask), vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(mix(from_px.a, to_px.a, mask) * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

const CROSSFADE_TRANSITION_WGSL: &str = r#"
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

@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);
    let rgb_srgb = clamp(mix(from_px.rgb, to_px.rgb, progress), vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(mix(from_px.a, to_px.a, progress) * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-render sits two levels below repo root")
        .to_path_buf()
}

fn snapshot_path(name: &str) -> PathBuf {
    repo_root().join("tests").join("snapshots").join(name)
}

fn verify_or_update_golden(rendered: &RgbaImageBuffer, golden_name: &str) {
    let path = snapshot_path(golden_name);
    if std::env::var("ZONDA_UPDATE_GOLDENS").ok().as_deref() == Some("1") {
        let png = encode_png_bytes(rendered).expect("encode golden png");
        fs::write(&path, png).expect("write golden png");
        return;
    }
    let golden = decode_png_bytes(&fs::read(&path).unwrap_or_else(|e| {
        panic!("failed to read committed golden {}: {e}", path.display())
    }))
    .expect("decode committed golden");
    assert_eq!(rendered.width, golden.width);
    assert_eq!(rendered.height, golden.height);
    let parity = compare_rgba_images(rendered, &golden).expect("compare golden parity");
    assert!(
        parity.max_channel_delta <= 2 && parity.psnr_db >= 45.0,
        "rendered WGSL frame did not match committed golden {golden_name} within cross-adapter Vulkan parity (Δ <= 2, PSNR >= 45 dB): {parity:?}"
    );
}

fn write_solid_or_quad_png(path: &Path, width: u32, height: u32, top_left: [u8; 4], bottom_right: [u8; 4]) {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let color = if x < width / 2 && y < height / 2 {
                top_left
            } else if x >= width / 2 && y >= height / 2 {
                bottom_right
            } else if x >= width / 2 {
                [
                    top_left[0].saturating_add(40),
                    bottom_right[1],
                    top_left[2],
                    255,
                ]
            } else {
                [
                    bottom_right[0],
                    top_left[1].saturating_add(40),
                    bottom_right[2],
                    255,
                ]
            };
            pixels.extend_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("rgba buf");
    let png = encode_png_bytes(&buf).expect("encode png");
    fs::write(path, png).expect("write png");
}

fn pixel_at(img: &RgbaImageBuffer, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * img.width + x) * 4) as usize;
    [
        img.pixels[idx],
        img.pixels[idx + 1],
        img.pixels[idx + 2],
        img.pixels[idx + 3],
    ]
}

fn build_filter_and_transition_project(tmp: &Path) -> (PathBuf, Project) {
    let scratch = tmp.join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir scratch");
    let png_a = scratch.join("clip_a.png");
    let png_b = scratch.join("clip_b.png");
    write_solid_or_quad_png(&png_a, 128, 96, [30, 110, 230, 255], [40, 180, 220, 255]);
    write_solid_or_quad_png(&png_b, 128, 96, [230, 50, 45, 255], [240, 175, 40, 255]);

    let proj_dir = tmp.join("v6-proj");
    let (canonical_dir, mut project) =
        init_project_in_dir(&proj_dir, "V6 WGSL Shaders", "2026-04-10T00:00:00Z")
            .expect("init project");
    let media_a =
        import_image_copy(&canonical_dir, &png_a, "clip-a-img", Some("clip_a.png")).expect("import a");
    let media_b =
        import_image_copy(&canonical_dir, &png_b, "clip-b-img", Some("clip_b.png")).expect("import b");
    project.media.insert(media_a.id.clone(), media_a);
    project.media.insert(media_b.id.clone(), media_b);

    // File-backed filter shader stored under `<project>/assets/shaders/color_grade.wgsl`.
    let shaders_dir = canonical_dir.join("assets").join("shaders");
    fs::create_dir_all(&shaders_dir).expect("mkdir shaders");
    fs::write(shaders_dir.join("color_grade.wgsl"), COLOR_GRADE_FILTER_WGSL).expect("write filter");

    project.compositions.insert(
        "comp-filter".to_string(),
        Composition {
            id: "comp-filter".to_string(),
            name: "Color Filter".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Quad".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 64.0,
                            y: 48.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "clip-a-img".to_string(),
                        },
                    }],
                }],
            },
        },
    );

    project.compositions.insert(
        "comp-transition".to_string(),
        Composition {
            id: "comp-transition".to_string(),
            name: "Clip Transition".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![
                        Track {
                            id: "track-a".to_string(),
                            name: "Clip A".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-a".to_string(),
                                name: "Clip A".to_string(),
                                media_id: "clip-a-img".to_string(),
                                timeline_in: ms(0),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                        Track {
                            id: "track-b".to_string(),
                            name: "Clip B".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-b".to_string(),
                                name: "Clip B".to_string(),
                                media_id: "clip-b-img".to_string(),
                                timeline_in: ms(500),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                    ],
                },
            },
        },
    );

    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders.insert(
        "color-grade".to_string(),
        ShaderAsset {
            id: "color-grade".to_string(),
            name: "Color Grade".to_string(),
            kind: ShaderKind::Filter,
            source: ShaderSource::AssetFile {
                path: "assets/shaders/color_grade.wgsl".to_string(),
            },
            sha256: Some(sha256_bytes(COLOR_GRADE_FILTER_WGSL.as_bytes())),
            params: vec![
                ShaderParamSpec {
                    name: "tint".to_string(),
                    slot: 0,
                    component: 0,
                    default: ShaderParamValue::Color(ColorRgba::from_u8(255, 255, 255, 255)),
                    min: Some(0.0),
                    max: Some(1.0),
                },
                ShaderParamSpec {
                    name: "brightness".to_string(),
                    slot: 1,
                    component: 0,
                    default: ShaderParamValue::Float(0.0),
                    min: Some(-1.0),
                    max: Some(1.0),
                },
                ShaderParamSpec {
                    name: "contrast".to_string(),
                    slot: 1,
                    component: 1,
                    default: ShaderParamValue::Float(1.0),
                    min: Some(0.0),
                    max: Some(4.0),
                },
                ShaderParamSpec {
                    name: "saturation".to_string(),
                    slot: 1,
                    component: 2,
                    default: ShaderParamValue::Float(1.0),
                    min: Some(0.0),
                    max: Some(4.0),
                },
                ShaderParamSpec {
                    name: "tint_strength".to_string(),
                    slot: 1,
                    component: 3,
                    default: ShaderParamValue::Float(0.0),
                    min: Some(0.0),
                    max: Some(1.0),
                },
            ],
        },
    );
    ext.shaders.insert(
        "wipe-horizontal".to_string(),
        ShaderAsset {
            id: "wipe-horizontal".to_string(),
            name: "Horizontal Wipe".to_string(),
            kind: ShaderKind::Transition,
            source: ShaderSource::Inline {
                wgsl: WIPE_TRANSITION_WGSL.to_string(),
            },
            sha256: Some(sha256_bytes(WIPE_TRANSITION_WGSL.as_bytes())),
            params: vec![ShaderParamSpec {
                name: "softness".to_string(),
                slot: 0,
                component: 0,
                default: ShaderParamValue::Float(0.0),
                min: Some(0.0),
                max: Some(0.5),
            }],
        },
    );

    ext.layer_filters
        .entry("comp-filter".to_string())
        .or_default()
        .entry("page-1".to_string())
        .or_default()
        .entry("layer-quad".to_string())
        .or_default()
        .push(ShaderFilterBinding {
            id: "fx-warm-grade".to_string(),
            shader_id: "color-grade".to_string(),
            enabled: true,
            params: BTreeMap::from([
                (
                    "tint".to_string(),
                    ShaderParamValue::Color(ColorRgba::from_u8(255, 140, 40, 255)),
                ),
                ("brightness".to_string(), ShaderParamValue::Float(0.12)),
                ("contrast".to_string(), ShaderParamValue::Float(1.15)),
                ("saturation".to_string(), ShaderParamValue::Float(0.85)),
                ("tint_strength".to_string(), ShaderParamValue::Float(0.75)),
            ]),
        });

    ext.transitions
        .entry("comp-transition".to_string())
        .or_default()
        .push(ClipTransitionBinding {
            id: "tr-wipe-ab".to_string(),
            from_track_id: "track-a".to_string(),
            from_clip_id: "clip-a".to_string(),
            to_track_id: "track-b".to_string(),
            to_clip_id: "clip-b".to_string(),
            shader_id: "wipe-horizontal".to_string(),
            enabled: true,
            params: BTreeMap::from([("softness".to_string(), ShaderParamValue::Float(0.0))]),
        });

    write_shader_effects_ext(&mut project, &ext).expect("write ext");
    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

#[test]
fn runtime_wgsl_filter_and_clip_transition_render_distinct_outputs_goldens_and_cache_per_format() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, project) = build_filter_and_transition_project(tmp.path());

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. Render color-grade filtered static scene and compare against unfiltered baseline.
    let mut unfiltered_project = project.clone();
    unfiltered_project.ext.clear();
    let unfiltered_scene = eval_static_composition(&unfiltered_project, "comp-filter").expect("eval unfiltered");
    let filtered_scene = eval_static_composition(&project, "comp-filter").expect("eval filtered");

    let unfiltered_img = gpu
        .render_scene_rgba_with_guides(&mut renderer, &proj_dir, &unfiltered_scene, None)
        .expect("render unfiltered");
    let filtered_img = gpu
        .render_scene_rgba_with_guides(&mut renderer, &proj_dir, &filtered_scene, None)
        .expect("render filtered");
    let filtered_img_repeat = gpu
        .render_scene_rgba_with_guides(&mut renderer, &proj_dir, &filtered_scene, None)
        .expect("render filtered repeat");

    assert_ne!(
        unfiltered_img.pixels, filtered_img.pixels,
        "color-grade WGSL filter must visibly alter rendered pixels"
    );
    assert_eq!(
        filtered_img.pixels, filtered_img_repeat.pixels,
        "same-process, same-format runtime filter render must be pixel-identical"
    );
    // Warm orange tint + brightness boost increases red and reduces blue on the blue top-left quadrant.
    let raw_tl = pixel_at(&unfiltered_img, 16, 16);
    let graded_tl = pixel_at(&filtered_img, 16, 16);
    assert!(graded_tl[0] > raw_tl[0] + 15, "expected warmer red: {raw_tl:?} -> {graded_tl:?}");
    assert!(graded_tl[2] + 40 < raw_tl[2], "expected attenuated blue: {raw_tl:?} -> {graded_tl:?}");
    verify_or_update_golden(&filtered_img, "v6_filter_color_grade_golden.png");

    // 2. Render clip-to-clip horizontal wipe transition at t = 0%, 50%, and 100% of overlap [500ms, 1500ms).
    let f_0 = eval(&project, "comp-transition", ms(500)).expect("eval 0%");
    let f_50 = eval(&project, "comp-transition", ms(1_000)).expect("eval 50%");
    let f_100 = eval(&project, "comp-transition", ms(1_500)).expect("eval 100%");

    let img_0 = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &f_0)
        .expect("render 0%");
    let img_50 = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &f_50)
        .expect("render 50%");
    let img_100 = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &f_100)
        .expect("render 100%");

    // Exact same-process repeat equality.
    let img_50_repeat = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &f_50)
        .expect("render 50% repeat");
    assert_eq!(img_50.pixels, img_50_repeat.pixels);

    // Distinct expected pixels at 0%, 50%, 100%.
    assert_ne!(img_0.pixels, img_50.pixels);
    assert_ne!(img_50.pixels, img_100.pixels);
    assert_ne!(img_0.pixels, img_100.pixels);

    // At 0%: left & right top pixels are clip A blue ([30, 110, 230]).
    // At 50%: left pixel (x=16) is clip B crimson ([230, 50, 45]), right pixel (x=112) is clip A!
    // At 100%: both sides are clip B.
    let p0_left = pixel_at(&img_0, 16, 16);
    let p50_left = pixel_at(&img_50, 16, 16);
    let p50_right = pixel_at(&img_50, 112, 16);
    let p100_left = pixel_at(&img_100, 16, 16);
    let p100_right = pixel_at(&img_100, 112, 16);
    assert!(p0_left[2] > 200 && p0_left[0] < 60, "t=0% left should be blue clip A: {p0_left:?}");
    assert!(p50_left[0] > 200 && p50_left[2] < 80, "t=50% left should be red clip B: {p50_left:?}");
    assert!(p50_right[2] > 200, "t=50% right should still be blue clip A: {p50_right:?}");
    assert_eq!(p50_left, p100_left, "wiped left side at 50% must match clip B at 100%");
    assert_ne!(p50_right, p100_right, "unwiped right side at 50% must differ from clip B at 100%");

    // Verify direct transition render at progress = 1.0 matches t = 100% pixel-for-pixel!
    let EvaluatedLayer::Transition(tr_template) = &f_50.layers[0] else {
        panic!("expected Transition at 50%");
    };
    let mut tr_100 = (**tr_template).clone();
    tr_100.progress = 1.0;
    tr_100.progress_bps = 10_000;
    let direct_tr_100_frame = EvaluatedFrame {
        time: ms(1_500),
        composition_id: f_100.composition_id.clone(),
        page_id: None,
        canvas_width: f_100.canvas_width,
        canvas_height: f_100.canvas_height,
        output_width: f_100.output_width,
        output_height: f_100.output_height,
        background: f_100.background,
        layers: vec![EvaluatedLayer::Transition(Box::new(tr_100))],
    };
    let img_tr_100 = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &direct_tr_100_frame)
        .expect("render direct progress=1.0 transition");
    assert_eq!(
        img_tr_100.pixels, img_100.pixels,
        "transition at progress=1.0 must match standalone incoming clip at 100%"
    );

    verify_or_update_golden(&img_0, "v6_transition_t0_golden.png");
    verify_or_update_golden(&img_50, "v6_transition_t50_golden.png");
    verify_or_update_golden(&img_100, "v6_transition_t100_golden.png");

    // 3. Direct `&mut wgpu::RenderPass<'_>` rendering into isolated non-zero-origin Rgba16Float
    // verifies per-`(shader_hash, TextureFormat)` pipeline caching and cross-format parity!
    let filter_hash = sha256_bytes(COLOR_GRADE_FILTER_WGSL.as_bytes());
    let wipe_hash = sha256_bytes(WIPE_TRANSITION_WGSL.as_bytes());
    assert!(renderer.runtime_pipeline_cached_for(
        &filter_hash,
        ShaderKind::Filter,
        wgpu::TextureFormat::Bgra8Unorm
    ));
    assert!(renderer.runtime_pipeline_cached_for(
        &wipe_hash,
        ShaderKind::Transition,
        wgpu::TextureFormat::Bgra8Unorm
    ));
    let count_before_f16 = renderer.cached_runtime_pipeline_count();

    let f16_params = ViewportDrawParams {
        rect: [16.0, 12.0, 128.0, 96.0],
        origin: [16.0, 12.0],
        size: [128, 96],
        scissor: [0, 0, 128, 96],
        format: wgpu::TextureFormat::Rgba16Float,
        srgb_blend: true,
        opacity: 1.0,
    };
    let f16_transition = gpu
        .render_frame_offscreen(&mut renderer, &proj_dir, &f_50, &f16_params)
        .expect("render transition into Rgba16Float");
    let parity = compare_rgba_images(&img_50, &f16_transition).expect("compare cross-format");
    assert!(
        parity.max_channel_delta <= 2 && parity.psnr_db >= 45.0,
        "Rgba16Float vs Bgra8Unorm transition parity failed: {parity:?}"
    );
    assert!(renderer.runtime_pipeline_cached_for(
        &wipe_hash,
        ShaderKind::Transition,
        wgpu::TextureFormat::Rgba16Float
    ));
    assert_eq!(renderer.cached_runtime_pipeline_count(), count_before_f16 + 1);

    // 4. Crossfade transition at 50% blends clip A and clip B halfway; filtered YUV420P video works too.
    let mut xfade_tr = (**tr_template).clone();
    xfade_tr.shader.source = ShaderSource::Inline {
        wgsl: CROSSFADE_TRANSITION_WGSL.to_string(),
    };
    xfade_tr.shader.expected_sha256 = Some(sha256_bytes(CROSSFADE_TRANSITION_WGSL.as_bytes()));
    let xfade_frame = EvaluatedFrame {
        time: ms(1_000),
        composition_id: "comp-xfade".to_string(),
        page_id: None,
        canvas_width: 128,
        canvas_height: 96,
        output_width: 128,
        output_height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Transition(Box::new(xfade_tr))],
    };
    let img_xfade = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &xfade_frame)
        .expect("render crossfade 50%");
    let xf_tl = pixel_at(&img_xfade, 16, 16);
    // Midpoint between [30, 110, 230] and [230, 50, 45] is ~[130, 80, 138].
    assert!((i16::from(xf_tl[0]) - 130).abs() <= 4, "xfade R mismatch: {xf_tl:?}");
    assert!((i16::from(xf_tl[1]) - 80).abs() <= 4, "xfade G mismatch: {xf_tl:?}");
    assert!((i16::from(xf_tl[2]) - 138).abs() <= 4, "xfade B mismatch: {xf_tl:?}");

    // 5. Filtered planar YUV420P video layer renders cleanly through pre-pass + runtime filter.
    let y_plane = vec![128u8; 64 * 64];
    let uv_plane = vec![128u8; 32 * 32];
    let yuv_key = yuv_layer_cache_key("track-v", "clip-v");
    renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            &yuv_key,
            Yuv420pPlaneData {
                width: 64,
                height: 64,
                y_plane: &y_plane,
                u_plane: &uv_plane,
                v_plane: &uv_plane,
                y_stride: 64,
                uv_stride: 32,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Full,
            },
        )
        .expect("upload yuv");
    let filtered_yuv_frame = EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp-yuv-fx".to_string(),
        page_id: None,
        canvas_width: 64,
        canvas_height: 64,
        output_width: 64,
        output_height: 64,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Filtered(Box::new(
            zonda_doc::EvaluatedFilteredLayer {
                source: EvaluatedVisualSource::Video(zonda_doc::EvaluatedVideoLayer {
                    track_id: "track-v".to_string(),
                    clip_id: "clip-v".to_string(),
                    media_id: "vid-1".to_string(),
                    storage: MediaStorage::CopiedAsset,
                    asset_path: "assets/v.mp4".to_string(),
                    source_time: Ticks::ZERO,
                    source_width: 64,
                    source_height: 64,
                    transform: Transform2D {
                        x: 32.0,
                        y: 32.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    opacity: 1.0,
                }),
                filters: vec![EvaluatedShaderPass {
                    binding_id: "fx-yuv".to_string(),
                    shader_id: "color-grade".to_string(),
                    kind: ShaderKind::Filter,
                    source: ShaderSource::Inline {
                        wgsl: COLOR_GRADE_FILTER_WGSL.to_string(),
                    },
                    expected_sha256: Some(filter_hash.clone()),
                    uniform_params: [
                        [1.0, 0.2, 0.2, 1.0],
                        [0.0, 1.0, 1.0, 1.0],
                        [0.0; 4],
                        [0.0; 4],
                    ],
                }],
            },
        ))],
    };
    let img_yuv_fx = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &filtered_yuv_frame)
        .expect("render filtered yuv");
    let center_yuv = pixel_at(&img_yuv_fx, 32, 32);
    assert!(
        center_yuv[0] > center_yuv[1] + 50 && center_yuv[0] > center_yuv[2] + 50,
        "red tint filter on neutral grey YUV video must yield strongly red pixels: {center_yuv:?}"
    );

    // 6. `release_gpu()` and `DeviceKey` change release all runtime shader GPU handles cleanly.
    assert!(renderer.cached_runtime_pipeline_count() >= 3);
    renderer.release_gpu();
    assert!(!renderer.has_gpu_resources());
    assert_eq!(renderer.cached_runtime_pipeline_count(), 0);
    assert!(!renderer.runtime_pipeline_cached_for(
        &filter_hash,
        ShaderKind::Filter,
        wgpu::TextureFormat::Bgra8Unorm
    ));

    // Re-binding with a new DeviceKey rebuilds cleanly and produces identical pixels.
    let new_key = DeviceKey(gpu.device_key().0.wrapping_add(100));
    assert!(renderer.ensure_device(new_key, gpu.device()));
    assert_eq!(renderer.cached_runtime_pipeline_count(), 0);
    let rebuilt_hash = renderer
        .validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            COLOR_GRADE_FILTER_WGSL,
            wgpu::TextureFormat::Bgra8Unorm,
        )
        .expect("recompile after DeviceKey change");
    assert_eq!(rebuilt_hash, filter_hash);
    assert_eq!(renderer.cached_runtime_pipeline_count(), 1);
}

#[test]
fn adversarial_malformed_oversized_and_mismatched_wgsl_fail_without_panicking_or_poisoning_gpu() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, project) = build_filter_and_transition_project(tmp.path());

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // 1. Oversized WGSL (> MAX_WGSL_SHADER_BYTES) rejected pre-parse.
    let oversized = " ".repeat(MAX_WGSL_SHADER_BYTES + 1);
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            &oversized,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderTooLarge { .. })
    ));

    // 2. Deep nesting rejected pre-parse.
    let deep = format!(
        "{}{}",
        "(".repeat(MAX_WGSL_NESTING_DEPTH + 4),
        ")".repeat(MAX_WGSL_NESTING_DEPTH + 4)
    );
    assert!(matches!(
        validate_runtime_wgsl(&deep, ShaderKind::Filter, MAX_WGSL_SHADER_BYTES),
        Err(RenderError::ShaderComplexityExceeded { .. })
    ));

    // 3. Syntactically invalid WGSL rejected cleanly.
    let bad_syntax = "@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { let x = ; }";
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            bad_syntax,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::InvalidShaderSyntax { .. })
    ));

    // 4. Contract mismatches:
    // 4a. Wrong entry point name (`fs_main` instead of `fs_filter`).
    let wrong_ep = COLOR_GRADE_FILTER_WGSL.replace("fn fs_filter", "fn fs_main");
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            &wrong_ep,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 4b. Compute shader forbidden.
    let compute_shader = "@compute @workgroup_size(1) fn fs_filter() {}";
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            compute_shader,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 4c. Extra forbidden @group(2) binding (collides with internal vertex uniforms).
    let extra_group = r#"
struct EffectUniforms { control: vec4<f32>, resolution: vec4<f32>, p0: vec4<f32>, p1: vec4<f32>, p2: vec4<f32>, p3: vec4<f32> }
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@group(2) @binding(0) var<uniform> sneak: vec4<f32>;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(input_tex, input_sampler, uv) + sneak * 0.0;
}
"#;
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            extra_group,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 4d. Oversized uniform struct (> 96 bytes) rejected before wgpu pipeline creation.
    let huge_uniform = r#"
struct TooBig { a: array<vec4<f32>, 8> }
@group(0) @binding(0) var<uniform> params: TooBig;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(input_tex, input_sampler, uv) + params.a[0] * 0.0;
}
"#;
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            huge_uniform,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 4e. Storage buffer forbidden.
    let storage_buf = r#"
@group(0) @binding(0) var<storage, read_write> bad: array<u32>;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    bad[0] = 1u;
    return textureSample(input_tex, input_sampler, uv);
}
"#;
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            storage_buf,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 4f. Transition shader bound as Filter rejected.
    assert!(matches!(
        renderer.validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            WIPE_TRANSITION_WGSL,
            wgpu::TextureFormat::Bgra8Unorm,
        ),
        Err(RenderError::ShaderContractMismatch { .. })
    ));

    // 5. File-backed shader SHA-256 tamper mismatch and symlink escape fail cleanly.
    let tampered_scene = eval_static_composition(&project, "comp-filter").expect("eval");
    let mut bad_hash_scene = tampered_scene.clone();
    if let EvaluatedLayer::Filtered(ref mut f) = bad_hash_scene.layers[0] {
        f.filters[0].expected_sha256 = Some("0".repeat(64));
    }
    assert!(matches!(
        gpu.render_scene_rgba_with_guides(&mut renderer, &proj_dir, &bad_hash_scene, None),
        Err(RenderError::ShaderHashMismatch { .. })
    ));

    let mut escape_scene = tampered_scene.clone();
    if let EvaluatedLayer::Filtered(ref mut f) = escape_scene.layers[0] {
        f.filters[0].source = ShaderSource::AssetFile {
            path: "assets/../../escape.wgsl".to_string(),
        };
    }
    assert!(matches!(
        gpu.render_scene_rgba_with_guides(&mut renderer, &proj_dir, &escape_scene, None),
        Err(RenderError::Doc(DocError::PathTraversal { .. }))
    ));

    // 6. CRITICAL: Zero cached broken pipelines and ZERO poisoned GPU state — subsequent valid
    // filter & transition renders on the exact same `OffscreenGpu` + `SceneRenderer` succeed!
    assert_eq!(renderer.cached_runtime_pipeline_count(), 0);
    let valid_filter = gpu
        .render_scene_rgba_with_guides(&mut renderer, &proj_dir, &tampered_scene, None)
        .expect("GPU device must remain completely healthy after adversarial rejections");
    verify_or_update_golden(&valid_filter, "v6_filter_color_grade_golden.png");

    let valid_tr_frame = eval(&project, "comp-transition", ms(1_000)).expect("eval valid tr");
    let valid_tr_img = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &valid_tr_frame)
        .expect("transition must succeed on same healthy GPU device");
    verify_or_update_golden(&valid_tr_img, "v6_transition_t50_golden.png");
}

#[test]
fn full_runtime_shader_cache_never_evicts_active_frame_modules_or_pipelines() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, project) = build_filter_and_transition_project(tmp.path());

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // Fill the runtime module cache to 127/128 entries and the runtime pipeline cache to
    // 255/256 entries so the very next multi-effect frame triggers both module and pipeline
    // eviction.
    let base_passthrough = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return textureSample(input_tex, input_sampler, uv) + params.control * 0.0;
}
"#;
    for i in 0..127usize {
        let src = format!("// filler shader {i}\n{base_passthrough}");
        renderer
            .validate_and_compile_runtime_shader(
                gpu.device(),
                ShaderKind::Filter,
                &src,
                wgpu::TextureFormat::Bgra8Unorm,
            )
            .expect("compile filler Bgra8Unorm");
        renderer
            .validate_and_compile_runtime_shader(
                gpu.device(),
                ShaderKind::Filter,
                &src,
                wgpu::TextureFormat::Rgba8Unorm,
            )
            .expect("compile filler Rgba8Unorm");
    }
    let extra_pipe_src = format!("// filler shader 0\n{base_passthrough}");
    renderer
        .validate_and_compile_runtime_shader(
            gpu.device(),
            ShaderKind::Filter,
            &extra_pipe_src,
            wgpu::TextureFormat::Rgba16Float,
        )
        .expect("compile 255th pipeline");
    assert_eq!(renderer.cached_runtime_pipeline_count(), 255);

    // Build a single frame combining a 2-pass filtered layer (2 distinct filter modules +
    // intermediate Rgba8Unorm prepass pipeline) AND a transition layer (1 distinct transition
    // module) so preparing & rendering the frame crosses both cache limits in one frame.
    let filtered_scene = eval_static_composition(&project, "comp-filter").expect("eval filtered");
    let tr_frame = eval(&project, "comp-transition", ms(1_000)).expect("eval transition 50%");

    let EvaluatedLayer::Filtered(mut filtered_layer) = filtered_scene.layers[0].clone() else {
        panic!("expected Filtered layer");
    };
    let intermediate_filter_wgsl = format!("// intermediate chain pass\n{COLOR_GRADE_FILTER_WGSL}");
    let mut second_pass = filtered_layer.filters[0].clone();
    second_pass.binding_id = "fx-chain-step-0".to_string();
    second_pass.source = ShaderSource::Inline {
        wgsl: intermediate_filter_wgsl.clone(),
    };
    second_pass.expected_sha256 = Some(sha256_bytes(intermediate_filter_wgsl.as_bytes()));
    filtered_layer.filters.insert(0, second_pass);

    let combined_frame = EvaluatedFrame {
        time: tr_frame.time,
        composition_id: "comp-combined-cache-eviction".to_string(),
        page_id: None,
        canvas_width: 128,
        canvas_height: 96,
        output_width: 128,
        output_height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![
            EvaluatedLayer::Filtered(filtered_layer),
            tr_frame.layers[0].clone(),
        ],
    };

    // Baseline render on a fresh renderer for pixel-identity comparison.
    let mut fresh_renderer = SceneRenderer::new();
    let expected = gpu
        .render_frame_rgba(&mut fresh_renderer, &proj_dir, &combined_frame)
        .expect("fresh renderer combined frame");

    // Render on the full-cache renderer: must evict only stale entries and NEVER evict modules
    // or pipelines needed by the active frame.
    let rendered = gpu
        .render_frame_rgba(&mut renderer, &proj_dir, &combined_frame)
        .expect("full-cache renderer must not fail with MissingPreparedShaderEffect");
    assert_eq!(
        rendered.pixels, expected.pixels,
        "full-cache eviction render must match fresh render pixel-for-pixel"
    );

    // Simulate `zonda-ui` reusing prepared frame state across multiple `render_frame_into_pass`
    // calls (and across target formats) without re-running `prepare_frame_effects`.
    for format in [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba16Float,
    ] {
        let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("cache-eviction-reuse-target"),
            size: wgpu::Extent3d {
                width: 128,
                height: 96,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("cache-eviction-reuse-encoder"),
            });
        let params = ViewportDrawParams {
            rect: [0.0, 0.0, 128.0, 96.0],
            origin: [0.0, 0.0],
            size: [128, 96],
            scissor: [0, 0, 128, 96],
            format,
            srgb_blend: true,
            opacity: 1.0,
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cache-eviction-reuse-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            renderer
                .render_frame_into_pass(
                    gpu.device(),
                    gpu.queue(),
                    &mut pass,
                    &combined_frame,
                    &params,
                )
                .expect("reused prepared state must render cleanly into any format");
        }
        gpu.queue().submit(std::iter::once(encoder.finish()));
    }

    // Part B: Fill only the pipeline cache (255/256 pipelines across 64 modules, leaving module
    // cache well under 128) so `prepare_frame_effects` does NOT evict modules, and
    // `render_frame_into_pass` specifically hits pipeline-cache eviction for a multi-effect frame.
    let mut pipe_full_renderer = SceneRenderer::new();
    pipe_full_renderer.ensure_device(gpu.device_key(), gpu.device());
    let formats = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureFormat::Bgra8UnormSrgb,
    ];
    let mut compiled_pipes = 0usize;
    'fill_pipes: for i in 0..64usize {
        let src = format!("// pipe filler {i}\n{base_passthrough}");
        for format in formats {
            if compiled_pipes >= 255 {
                break 'fill_pipes;
            }
            pipe_full_renderer
                .validate_and_compile_runtime_shader(gpu.device(), ShaderKind::Filter, &src, format)
                .expect("compile pipe filler");
            compiled_pipes += 1;
        }
    }
    assert_eq!(pipe_full_renderer.cached_runtime_pipeline_count(), 255);
    let rendered_pipe_evict = gpu
        .render_frame_rgba(&mut pipe_full_renderer, &proj_dir, &combined_frame)
        .expect("pipeline-only cache saturation must not evict active frame pipelines");
    assert_eq!(
        rendered_pipe_evict.pixels, expected.pixels,
        "pipeline-only cache eviction render must match fresh render pixel-for-pixel"
    );
}
