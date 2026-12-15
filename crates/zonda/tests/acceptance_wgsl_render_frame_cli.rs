use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    AppliedShaderEffectsExt, Clip, ClipTransitionBinding, ColorRgba, Composition, CompositionKind,
    Deliverable, ExportFormat, ShaderAsset, ShaderFilterBinding, ShaderKind, ShaderParamSpec,
    ShaderParamValue, ShaderSource, Timeline, Track, TrackKind, Transform2D, eval_deliverable_at,
    import_image_copy, init_project_in_dir, save_project_dir, sha256_bytes,
    write_shader_effects_ext,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, decode_png_bytes, encode_png_bytes,
};
use zonda_time::{FrameRate, Rational, Ticks};

const TINT_FILTER_WGSL: &str = r#"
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
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let px = textureSample(input_tex, input_sampler, uv);
    let rgb = clamp(mix(px.rgb, px.rgb * params.p0.rgb, params.p1.x), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(px.a * params.control.y, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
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
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var from_tex: texture_2d<f32>;
@group(1) @binding(1) var to_tex: texture_2d<f32>;
@group(1) @binding(2) var input_sampler: sampler;
@fragment fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);
    let mask = select(0.0, 1.0, progress >= 1.0 || (progress > 0.0 && uv.x <= progress));
    let rgb = clamp(mix(from_px.rgb, to_px.rgb, mask), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(mix(from_px.a, to_px.a, mask) * params.control.y, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("ms")
}

fn write_solid_png(path: &Path, width: u32, height: u32, rgba: [u8; 4]) {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        pixels.extend_from_slice(&rgba);
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("buf");
    fs::write(path, encode_png_bytes(&buf).expect("png")).expect("write");
}

#[test]
fn zonda_render_frame_cli_renders_wgsl_filter_and_transition_at_0_50_100_with_exact_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir");
    let img_a = scratch.join("a.png");
    let img_b = scratch.join("b.png");
    write_solid_png(&img_a, 96, 64, [200, 200, 200, 255]);
    write_solid_png(&img_b, 96, 64, [40, 210, 90, 255]);

    let (proj_dir, mut project) = init_project_in_dir(
        &tmp.path().join("cli-wgsl-proj"),
        "CLI WGSL Parity",
        "2026-04-10T00:00:00Z",
    )
    .expect("init");
    let media_a = import_image_copy(&proj_dir, &img_a, "img-a", Some("a.png")).expect("import a");
    let media_b = import_image_copy(&proj_dir, &img_b, "img-b", Some("b.png")).expect("import b");
    project.media.insert(media_a.id.clone(), media_a);
    project.media.insert(media_b.id.clone(), media_b);

    let shaders_dir = proj_dir.join("assets").join("shaders");
    fs::create_dir_all(&shaders_dir).expect("mkdir shaders");
    fs::write(shaders_dir.join("tint.wgsl"), TINT_FILTER_WGSL).expect("write tint.wgsl");

    project.compositions.insert(
        "comp-v6".to_string(),
        Composition {
            id: "comp-v6".to_string(),
            name: "V6 Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 96,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![
                        Track {
                            id: "t1".to_string(),
                            name: "Clip A".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "c1".to_string(),
                                name: "Clip A".to_string(),
                                media_id: "img-a".to_string(),
                                timeline_in: ms(0),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 48.0,
                                    y: 32.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                        Track {
                            id: "t2".to_string(),
                            name: "Clip B".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "c2".to_string(),
                                name: "Clip B".to_string(),
                                media_id: "img-b".to_string(),
                                timeline_in: ms(500),
                                duration: ms(1_500),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 48.0,
                                    y: 32.0,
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
    project.deliverables.insert(
        "deliv-v6".to_string(),
        Deliverable {
            id: "deliv-v6".to_string(),
            name: "V6 Cut".to_string(),
            composition_id: "comp-v6".to_string(),
            format: ExportFormat::Png,
            width: 96,
            height: 64,
            copy_docs: vec![],
        },
    );

    let mut ext = AppliedShaderEffectsExt::default();
    ext.shaders.insert(
        "tint".to_string(),
        ShaderAsset {
            id: "tint".to_string(),
            name: "Warm Tint".to_string(),
            kind: ShaderKind::Filter,
            source: ShaderSource::AssetFile {
                path: "assets/shaders/tint.wgsl".to_string(),
            },
            sha256: Some(sha256_bytes(TINT_FILTER_WGSL.as_bytes())),
            params: vec![
                ShaderParamSpec {
                    name: "tint".to_string(),
                    slot: 0,
                    component: 0,
                    default: ShaderParamValue::Color(ColorRgba::from_u8(255, 100, 50, 255)),
                    min: Some(0.0),
                    max: Some(1.0),
                },
                ShaderParamSpec {
                    name: "strength".to_string(),
                    slot: 1,
                    component: 0,
                    default: ShaderParamValue::Float(1.0),
                    min: Some(0.0),
                    max: Some(1.0),
                },
            ],
        },
    );
    ext.shaders.insert(
        "wipe".to_string(),
        ShaderAsset {
            id: "wipe".to_string(),
            name: "Wipe".to_string(),
            kind: ShaderKind::Transition,
            source: ShaderSource::Inline {
                wgsl: WIPE_TRANSITION_WGSL.to_string(),
            },
            sha256: Some(sha256_bytes(WIPE_TRANSITION_WGSL.as_bytes())),
            params: vec![],
        },
    );
    ext.clip_filters
        .entry("comp-v6".to_string())
        .or_default()
        .entry("t1".to_string())
        .or_default()
        .entry("c1".to_string())
        .or_default()
        .push(ShaderFilterBinding {
            id: "fx-c1".to_string(),
            shader_id: "tint".to_string(),
            enabled: true,
            params: BTreeMap::new(),
        });
    ext.transitions
        .entry("comp-v6".to_string())
        .or_default()
        .push(ClipTransitionBinding {
            id: "tr-v6".to_string(),
            from_track_id: "t1".to_string(),
            from_clip_id: "c1".to_string(),
            to_track_id: "t2".to_string(),
            to_clip_id: "c2".to_string(),
            shader_id: "wipe".to_string(),
            enabled: true,
            params: BTreeMap::new(),
        });
    write_shader_effects_ext(&mut project, &ext).expect("write ext");
    save_project_dir(&proj_dir, &project).expect("save project");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    let bin = env!("CARGO_BIN_EXE_zonda");
    let mut cli_images = Vec::new();

    for (label, tick) in [
        ("t0", ms(500)),
        ("t50", ms(1_000)),
        ("t100", ms(1_500)),
    ] {
        let out_rel = format!("v6_{label}.png");
        let output = Command::new(bin)
            .args([
                "render-frame",
                "--t",
                &tick.as_i64().to_string(),
                "--project",
                &proj_dir.to_string_lossy(),
                "--deliverable",
                "deliv-v6",
                "--out",
                &out_rel,
            ])
            .output()
            .expect("run zonda render-frame");
        assert!(
            output.status.success(),
            "zonda render-frame failed for {label}: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let cli_png = fs::read(proj_dir.join("exports").join(&out_rel)).expect("read cli png");
        let cli_img = decode_png_bytes(&cli_png).expect("decode cli png");

        let frame = eval_deliverable_at(&project, "deliv-v6", tick).expect("eval");
        let direct_img = gpu
            .render_frame_rgba(&mut renderer, &proj_dir, &frame)
            .expect("render direct");

        assert_eq!(
            cli_img.pixels, direct_img.pixels,
            "CLI zonda render-frame --t must match in-process OffscreenGpu pixel-for-pixel at {label}"
        );
        cli_images.push(cli_img);
    }

    assert_ne!(cli_images[0].pixels, cli_images[1].pixels);
    assert_ne!(cli_images[1].pixels, cli_images[2].pixels);
    assert_ne!(cli_images[0].pixels, cli_images[2].pixels);
}
