use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedImageLayer, EvaluatedLayer,
    EvaluatedScene, ExportFormat, Layer, LayerKind, Page, Transform2D, eval_deliverable,
    import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_render::{
    DeviceKey, OffscreenGpu, SceneRenderer, ViewportDrawParams, clamp_scissor, compare_rgba_images,
    decode_png_bytes,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-render sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn golden_png_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join("a2_static_export_golden.png")
}

fn build_golden_project(tmp: &TempDir) -> (PathBuf, EvaluatedScene) {
    let project_dir = tmp.path().join("golden-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Golden Tracer", "2026-12-15T10:00:00Z")
            .expect("init project");

    let media = import_image_copy(&canonical_dir, &fixture_quad_path(), "media-quad", None)
        .expect("import quad fixture");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Golden Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 20, 40, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Transformed Quad".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 0.8,
                        transform: Transform2D {
                            x: 72.0,
                            y: 52.0,
                            scale_x: 2.0,
                            scale_y: 1.0,
                            rotation_deg: 90.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Golden PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
    let scene = eval_deliverable(&project, "deliv-main").expect("eval deliverable");
    (canonical_dir, scene)
}

#[test]
fn offscreen_bgra8_export_matches_committed_golden_pixel_for_pixel() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, scene) = build_golden_project(&tmp);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    let out_path = project_dir.join("exports").join("golden-check.png");
    let rendered = gpu
        .export_scene_png(&mut renderer, &project_dir, &scene, &out_path)
        .expect("export png");

    let exported_bytes = fs::read(&out_path).expect("read exported png");
    let decoded_export = decode_png_bytes(&exported_bytes).expect("decode exported png");
    assert_eq!(decoded_export, rendered);

    let golden_bytes = fs::read(golden_png_path()).expect("read committed golden png");
    let golden = decode_png_bytes(&golden_bytes).expect("decode golden png");

    assert_eq!(decoded_export.width, golden.width);
    assert_eq!(decoded_export.height, golden.height);
    assert_eq!(
        decoded_export.pixels, golden.pixels,
        "same-process, same-format offscreen PNG render must match committed golden pixel-for-pixel"
    );
}

#[test]
fn cross_format_parity_rgba16float_isolated_vs_bgra8unorm_offscreen() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut scene) = build_golden_project(&tmp);

    // Non-axis-aligned rotation, non-uniform scale, partial opacity to stress cross-format parity.
    let EvaluatedLayer::Image(first_layer) = &mut scene.layers[0] else {
        panic!("expected EvaluatedLayer::Image");
    };
    first_layer.transform = Transform2D {
        x: 66.0,
        y: 49.0,
        scale_x: 1.35,
        scale_y: 0.9,
        rotation_deg: 27.5,
    };
    first_layer.opacity = 0.72;

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    let bgra_params = ViewportDrawParams::full_target(
        scene.output_width,
        scene.output_height,
        wgpu::TextureFormat::Bgra8Unorm,
        true,
    );
    let bgra_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &bgra_params)
        .expect("render Bgra8Unorm");

    // 1. Isolated Rgba16Float target with Rune premultiplied sRGB (`srgb_blend = true`) and non-zero origin.
    let f16_srgb_params = ViewportDrawParams {
        rect: [48.0, 24.0, scene.output_width as f32, scene.output_height as f32],
        origin: [48.0, 24.0],
        size: [scene.output_width, scene.output_height],
        scissor: [0, 0, scene.output_width, scene.output_height],
        format: wgpu::TextureFormat::Rgba16Float,
        srgb_blend: true,
        opacity: 1.0,
    };
    let f16_srgb_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &f16_srgb_params)
        .expect("render Rgba16Float srgb_blend=true");

    let metrics_srgb = compare_rgba_images(&bgra_img, &f16_srgb_img).expect("compare srgb");
    assert!(
        metrics_srgb.max_channel_delta <= 2 || metrics_srgb.psnr_db >= 45.0,
        "Rgba16Float (srgb_blend=true) vs Bgra8Unorm parity failed: {metrics_srgb:?}"
    );

    // 2. Pipeline cache must now hold distinct entries for Bgra8Unorm and Rgba16Float.
    assert!(renderer.pipeline_cached_for(wgpu::TextureFormat::Bgra8Unorm));
    assert!(renderer.pipeline_cached_for(wgpu::TextureFormat::Rgba16Float));
    assert_eq!(renderer.cached_pipeline_count(), 2);

    // Re-rendering Bgra8Unorm reuses the cached pipeline without growing cache count.
    let _ = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &bgra_params)
        .expect("re-render Bgra8Unorm");
    assert_eq!(renderer.cached_pipeline_count(), 2);
}

#[test]
fn viewport_origin_scissor_srgb_blend_device_key_release_gpu_and_dynamic_uniforms() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, scene) = build_golden_project(&tmp);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. Origin subtraction: non-zero origin [120, 80] with rect [120, 80, 128, 96] matches origin [0, 0].
    let base_params =
        ViewportDrawParams::full_target(128, 96, wgpu::TextureFormat::Bgra8Unorm, true);
    let offset_params = ViewportDrawParams {
        rect: [120.0, 80.0, 128.0, 96.0],
        origin: [120.0, 80.0],
        size: [128, 96],
        scissor: [0, 0, 128, 96],
        format: wgpu::TextureFormat::Bgra8Unorm,
        srgb_blend: true,
        opacity: 1.0,
    };
    let base_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &base_params)
        .expect("render base");
    let offset_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &offset_params)
        .expect("render with origin");
    assert_eq!(
        base_img.pixels, offset_img.pixels,
        "origin subtraction must place isolated layer identically"
    );

    // 2. Scissor clamping and enforcement: pixels outside scissor remain transparent clear (0,0,0,0).
    assert_eq!(clamp_scissor([10, 20, 50, 40], [40, 50]), Some([10, 20, 30, 30]));
    assert_eq!(clamp_scissor([100, 100, 50, 50], [40, 50]), None);
    assert_eq!(clamp_scissor([0, 0, 0, 10], [40, 50]), None);

    let scissored_params = ViewportDrawParams {
        rect: [0.0, 0.0, 128.0, 96.0],
        origin: [0.0, 0.0],
        size: [128, 96],
        scissor: [60, 30, 20, 20],
        format: wgpu::TextureFormat::Bgra8Unorm,
        srgb_blend: true,
        opacity: 1.0,
    };
    let scissored_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &scissored_params)
        .expect("render scissored");
    // Pixel (0, 0) outside scissor must remain transparent black.
    assert_eq!(&scissored_img.pixels[0..4], &[0, 0, 0, 0]);
    // Pixel (70, 40) inside scissor must match un-scissored pixel (70, 40).
    let idx = (40 * 128 + 70) * 4;
    assert_eq!(
        &scissored_img.pixels[idx..idx + 4],
        &base_img.pixels[idx..idx + 4]
    );

    // Out-of-bounds scissor skips draw cleanly without GPU validation error.
    let empty_scissor_params = ViewportDrawParams {
        scissor: [500, 500, 10, 10],
        ..base_params
    };
    let empty_img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &empty_scissor_params)
        .expect("render empty scissor");
    assert!(empty_img.pixels.iter().all(|&b| b == 0));

    // 3. `srgb_blend = true` vs `srgb_blend = false` on linear Bgra8Unorm target produces distinct output.
    // On a non-sRGB Bgra8Unorm target:
    // - srgb_blend = true outputs sRGB ~128 for a 0.5 mid-gray background.
    // - srgb_blend = false outputs linear ~55 (srgb_to_linear(0.5) ≈ 0.214 * 255 ≈ 55).
    let mid_gray_scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "mid".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 16,
        canvas_height: 16,
        output_width: 16,
        output_height: 16,
        background: ColorRgba {
            r: 0.5,
            g: 0.5,
            b: 0.5,
            a: 1.0,
        },
        layers: vec![],
    };
    let srgb_out = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &mid_gray_scene,
            &ViewportDrawParams::full_target(16, 16, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("srgb_blend=true");
    let linear_out = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &mid_gray_scene,
            &ViewportDrawParams::full_target(16, 16, wgpu::TextureFormat::Bgra8Unorm, false),
        )
        .expect("srgb_blend=false");
    let srgb_r = srgb_out.pixels[0];
    let linear_r = linear_out.pixels[0];
    assert!(
        (126..=130).contains(&srgb_r),
        "expected srgb_blend=true mid-gray ~128, got {srgb_r}"
    );
    assert!(
        (52..=57).contains(&linear_r),
        "expected srgb_blend=false mid-gray linear ~55, got {linear_r}"
    );

    // 4. Dynamic uniform offsets: two distinct layers in one pass do not clobber each other.
    let EvaluatedLayer::Image(ref base_img_layer) = scene.layers[0] else {
        panic!("expected EvaluatedLayer::Image");
    };
    let two_layer_scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "two-layers".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 128,
        canvas_height: 64,
        output_width: 128,
        output_height: 64,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![
            EvaluatedLayer::Image(EvaluatedImageLayer {
                layer_id: "left".to_string(),
                media_id: base_img_layer.media_id.clone(),
                asset_path: base_img_layer.asset_path.clone(),
                source_width: 32,
                source_height: 32,
                transform: Transform2D {
                    x: 32.0,
                    y: 32.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
            EvaluatedLayer::Image(EvaluatedImageLayer {
                layer_id: "right".to_string(),
                media_id: base_img_layer.media_id.clone(),
                asset_path: base_img_layer.asset_path.clone(),
                source_width: 32,
                source_height: 32,
                transform: Transform2D {
                    x: 96.0,
                    y: 32.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 180.0,
                },
                opacity: 1.0,
            }),
        ],
    };
    let two_img = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &two_layer_scene,
            &ViewportDrawParams::full_target(128, 64, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("render two layers");
    // Top-left of left layer (24, 24) is Q0 Red (220, 40, 40, 255).
    let left_px = &two_img.pixels[(24 * 128 + 24) * 4..(24 * 128 + 24) * 4 + 4];
    assert_eq!(left_px, &[220, 40, 40, 255]);
    // Top-left of right layer (88, 24) is rotated 180 deg -> Q3 Gold (240, 200, 40, 255).
    let right_px = &two_img.pixels[(24 * 128 + 88) * 4..(24 * 128 + 88) * 4 + 4];
    assert_eq!(right_px, &[240, 200, 40, 255]);

    // 5. DeviceKey recreation and release_gpu().
    assert!(renderer.has_gpu_resources());
    assert_eq!(renderer.device_key(), Some(gpu.device_key()));
    assert!(renderer.cached_pipeline_count() >= 1);

    let next_key = DeviceKey(gpu.device_key().0.wrapping_add(1));
    let recreated = renderer.ensure_device(next_key, gpu.device());
    assert!(recreated, "changing DeviceKey must recreate GPU state");
    assert_eq!(renderer.device_key(), Some(next_key));
    assert_eq!(
        renderer.cached_pipeline_count(),
        0,
        "recreating device must clear old cached pipelines"
    );

    let unchanged = renderer.ensure_device(next_key, gpu.device());
    assert!(!unchanged, "same DeviceKey must keep GPU state");

    renderer.release_gpu();
    assert!(!renderer.has_gpu_resources());
    assert_eq!(renderer.device_key(), None);
    assert_eq!(renderer.cached_pipeline_count(), 0);

    // Renderer can cleanly re-initialize and render after release_gpu().
    let after_release = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &base_params)
        .expect("render after release_gpu");
    assert_eq!(after_release.pixels, base_img.pixels);
}
