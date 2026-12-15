use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedFrame, EvaluatedLayer,
    EvaluatedVideoLayer, ExportFormat, Layer, LayerKind, MediaStorage, Page, Transform2D,
    eval_deliverable, import_image_copy, init_project_in_dir,
};
use zonda_render::{
    OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    Yuv420pPlaneData, YuvColorRange, YuvColorSpace, compare_rgba_images, encode_png_bytes,
    yuv_layer_cache_key,
};
use zonda_time::Ticks;

fn solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        pixels.extend_from_slice(&rgba);
    }
    let img = RgbaImageBuffer::new(width, height, pixels).expect("valid buffer");
    encode_png_bytes(&img).expect("encode solid png")
}

fn make_single_image_project(
    dir: &std::path::Path,
    image_bytes: &[u8],
    rotation_deg: f32,
) -> (PathBuf, zonda_doc::EvaluatedScene) {
    let src = dir.with_extension("src.png");
    fs::write(&src, image_bytes).expect("write src png");
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Edge Case", "2026-12-15T10:00:00Z").expect("init project");
    let media = import_image_copy(&canonical_dir, &src, "shared-id", None).expect("import");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "C1".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "P1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(25, 35, 50, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "L1".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 32.0,
                            y: 32.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg,
                        },
                        content: LayerKind::Image {
                            media_id: "shared-id".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "d1".to_string(),
        Deliverable {
            id: "d1".to_string(),
            name: "D1".to_string(),
            composition_id: "c1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    let scene = eval_deliverable(&project, "d1").expect("eval");
    (canonical_dir, scene)
}

#[test]
fn linear_rgba16float_and_bgra8unormsrgb_parity_match_bgra8unorm() {
    let tmp = TempDir::new().expect("tempdir");
    let img_bytes = solid_png_bytes(32, 32, [180, 90, 210, 255]);
    let (project_dir, scene) = make_single_image_project(&tmp.path().join("p"), &img_bytes, 19.0);

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();

    let bgra = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("bgra8unorm");

    let f16_linear = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Rgba16Float, false),
        )
        .expect("rgba16float linear");

    let bgra_srgb = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &scene,
            &ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Bgra8UnormSrgb, false),
        )
        .expect("bgra8unormsrgb");

    let m_f16 = compare_rgba_images(&bgra, &f16_linear).expect("compare f16 linear");
    assert!(
        m_f16.max_channel_delta <= 2 || m_f16.psnr_db >= 45.0,
        "linear Rgba16Float parity failed: {m_f16:?}"
    );

    let m_srgb = compare_rgba_images(&bgra, &bgra_srgb).expect("compare bgra8srgb");
    assert!(
        m_srgb.max_channel_delta <= 2 || m_srgb.psnr_db >= 45.0,
        "Bgra8UnormSrgb parity failed: {m_srgb:?}"
    );
}

#[test]
fn multi_viewport_single_render_pass_uses_distinct_dynamic_uniforms() {
    let tmp = TempDir::new().expect("tempdir");
    let red_bytes = solid_png_bytes(16, 16, [220, 30, 30, 255]);
    let blue_bytes = solid_png_bytes(16, 16, [30, 80, 230, 255]);
    let (red_dir, red_scene) = make_single_image_project(&tmp.path().join("red"), &red_bytes, 0.0);
    let (blue_dir, blue_scene) =
        make_single_image_project(&tmp.path().join("blue"), &blue_bytes, 0.0);

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());
    renderer.begin_frame();

    // Upload two distinct media IDs into the same renderer.
    let mut blue_scene_distinct = blue_scene.clone();
    let EvaluatedLayer::Image(blue_img) = &mut blue_scene_distinct.layers[0] else {
        panic!("expected EvaluatedLayer::Image");
    };
    blue_img.media_id = "blue-id".to_string();
    renderer
        .prepare_scene_from_project(gpu.device(), gpu.queue(), &red_dir, &red_scene)
        .expect("prep red");
    renderer
        .prepare_scene_from_project(gpu.device(), gpu.queue(), &blue_dir, &blue_scene_distinct)
        .expect("prep blue");

    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("multi-viewport target"),
        size: wgpu::Extent3d {
            width: 128,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("multi-viewport readback"),
        size: 512 * 64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("multi-viewport pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        let left_slot = ViewportDrawParams {
            rect: [0.0, 0.0, 64.0, 64.0],
            origin: [0.0, 0.0],
            size: [128, 64],
            scissor: [0, 0, 64, 64],
            format: wgpu::TextureFormat::Rgba8Unorm,
            srgb_blend: true,
            opacity: 1.0,
        };
        let right_slot = ViewportDrawParams {
            rect: [64.0, 0.0, 64.0, 64.0],
            origin: [0.0, 0.0],
            size: [128, 64],
            scissor: [64, 0, 64, 64],
            format: wgpu::TextureFormat::Rgba8Unorm,
            srgb_blend: true,
            opacity: 1.0,
        };

        renderer
            .render_into_pass(gpu.device(), gpu.queue(), &mut pass, &red_scene, &left_slot)
            .expect("render left viewport");
        renderer
            .render_into_pass(
                gpu.device(),
                gpu.queue(),
                &mut pass,
                &blue_scene_distinct,
                &right_slot,
            )
            .expect("render right viewport");
    }

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(512),
                rows_per_image: Some(64),
            },
        },
        wgpu::Extent3d {
            width: 128,
            height: 64,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue().submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("recv").expect("map");
    let mapped = slice.get_mapped_range().expect("mapped");

    // Center of left viewport (32, 32) must be red; center of right viewport (96, 32) must be blue.
    let left_off = 32 * 512 + 32 * 4;
    let right_off = 32 * 512 + 96 * 4;
    assert_eq!(&mapped[left_off..left_off + 4], &[220, 30, 30, 255]);
    assert_eq!(&mapped[right_off..right_off + 4], &[30, 80, 230, 255]);
}

#[test]
fn reusing_renderer_across_projects_does_not_alias_same_media_id_and_dimensions() {
    let tmp = TempDir::new().expect("tempdir");
    let red_bytes = solid_png_bytes(16, 16, [220, 20, 20, 255]);
    let green_bytes = solid_png_bytes(16, 16, [20, 220, 20, 255]);

    // Both projects use identical media_id "shared-id" and identical dimensions 16x16.
    let (red_dir, red_scene) = make_single_image_project(&tmp.path().join("p_red"), &red_bytes, 0.0);
    let (green_dir, green_scene) =
        make_single_image_project(&tmp.path().join("p_green"), &green_bytes, 0.0);

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Bgra8Unorm, true);

    let first = gpu
        .render_scene_offscreen(&mut renderer, &red_dir, &red_scene, &params)
        .expect("render red");
    let second = gpu
        .render_scene_offscreen(&mut renderer, &green_dir, &green_scene, &params)
        .expect("render green");

    let center = (32 * 64 + 32) * 4;
    assert_eq!(&first.pixels[center..center + 4], &[220, 20, 20, 255]);
    assert_eq!(&second.pixels[center..center + 4], &[20, 220, 20, 255]);
}

#[test]
fn dimensions_exceeding_device_max_texture_dimension_return_render_error_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let gpu = OffscreenGpu::new().expect("gpu");
    let max_dim = gpu.device().limits().max_texture_dimension_2d;
    let over_dim = max_dim + 1;

    // 1. Deliverable/target width above device max_texture_dimension_2d (but <= MAX_CANVAS_DIMENSION).
    let small_png = solid_png_bytes(16, 16, [200, 100, 50, 255]);
    let (project_dir, mut scene) =
        make_single_image_project(&tmp.path().join("over-target"), &small_png, 0.0);
    scene.output_width = over_dim;
    scene.output_height = 16;

    let mut renderer = SceneRenderer::new();
    let target_err = gpu
        .export_scene_png(
            &mut renderer,
            &project_dir,
            &scene,
            &project_dir.join("exports").join("too-wide.png"),
        )
        .expect_err("target wider than max_texture_dimension_2d must fail cleanly");
    assert!(
        matches!(
            target_err,
            RenderError::InvalidDimensions { width, height: 16 } if width == over_dim
        ),
        "expected InvalidDimensions, got: {target_err:?}"
    );

    // 2. Imported wide PNG (e.g. 8193x2, valid in zonda-doc) rejected cleanly before create_texture.
    let wide_png = solid_png_bytes(over_dim, 2, [40, 180, 220, 255]);
    let (wide_dir, wide_scene) =
        make_single_image_project(&tmp.path().join("over-source"), &wide_png, 0.0);
    let source_err = gpu
        .export_scene_png(
            &mut renderer,
            &wide_dir,
            &wide_scene,
            &wide_dir.join("exports").join("wide-src.png"),
        )
        .expect_err("source image wider than max_texture_dimension_2d must fail cleanly");
    assert!(
        matches!(
            source_err,
            RenderError::InvalidDimensions { width, height: 2 } if width == over_dim
        ),
        "expected InvalidDimensions, got: {source_err:?}"
    );

    // 3. Direct upload_image call above device max_texture_dimension_2d also fails cleanly.
    renderer.ensure_device(gpu.device_key(), gpu.device());
    let raw_pixels = vec![255u8; (over_dim as usize) * 2 * 4];
    let upload_err = renderer
        .upload_image(
            gpu.device(),
            gpu.queue(),
            "direct-wide",
            over_dim,
            2,
            &raw_pixels,
        )
        .expect_err("direct upload wider than max_texture_dimension_2d must fail cleanly");
    assert!(
        matches!(
            upload_err,
            RenderError::InvalidDimensions { width, height: 2 } if width == over_dim
        ),
        "expected InvalidDimensions, got: {upload_err:?}"
    );
}

#[test]
fn multi_track_yuv_uses_composite_track_clip_key_and_rejects_missing_upload() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("yuv-keys"), "YUV Keys", "2026-12-15T10:00:00Z")
            .expect("init");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    let solid_yuv = |y: u8, u: u8, v: u8| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (vec![y; 32 * 32], vec![u; 16 * 16], vec![v; 16 * 16])
    };
    // BT.709 limited-range Red (~220,40,40) and Blue (~40,80,221).
    let (y_r, u_r, v_r) = solid_yuv(83, 110, 207);
    let (y_b, u_b, v_b) = solid_yuv(86, 194, 105);

    // Upload both clips with the SAME clip_id ("c1") on two distinct tracks using composite keys.
    renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            &yuv_layer_cache_key("track-a", "c1"),
            Yuv420pPlaneData {
                width: 32,
                height: 32,
                y_plane: &y_r,
                u_plane: &u_r,
                v_plane: &v_r,
                y_stride: 32,
                uv_stride: 16,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect("upload track-a/c1");
    renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            &yuv_layer_cache_key("track-b", "c1"),
            Yuv420pPlaneData {
                width: 32,
                height: 32,
                y_plane: &y_b,
                u_plane: &u_b,
                v_plane: &v_b,
                y_stride: 32,
                uv_stride: 16,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect("upload track-b/c1");

    let two_track_frame = EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp-multi".to_string(),
        page_id: None,
        canvas_width: 64,
        canvas_height: 32,
        output_width: 64,
        output_height: 32,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![
            EvaluatedLayer::Video(EvaluatedVideoLayer {
                track_id: "track-a".to_string(),
                clip_id: "c1".to_string(),
                media_id: "shared-vid".to_string(),
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/v.mp4".to_string(),
                source_time: Ticks::ZERO,
                source_width: 32,
                source_height: 32,
                transform: Transform2D {
                    x: 16.0,
                    y: 16.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
            EvaluatedLayer::Video(EvaluatedVideoLayer {
                track_id: "track-b".to_string(),
                clip_id: "c1".to_string(),
                media_id: "shared-vid".to_string(),
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/v.mp4".to_string(),
                source_time: Ticks::from_millis(500).expect("500ms"),
                source_width: 32,
                source_height: 32,
                transform: Transform2D {
                    x: 48.0,
                    y: 16.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
        ],
    };

    let params = ViewportDrawParams::full_target(64, 32, wgpu::TextureFormat::Bgra8Unorm, true);
    let rendered = gpu
        .render_frame_offscreen(&mut renderer, &project_dir, &two_track_frame, &params)
        .expect("render multi-track frame");
    let left_px = &rendered.pixels[(16 * 64 + 16) * 4..(16 * 64 + 16) * 4 + 4];
    let right_px = &rendered.pixels[(16 * 64 + 48) * 4..(16 * 64 + 48) * 4 + 4];
    assert_eq!(left_px, &[220, 40, 40, 255]);
    assert_eq!(right_px, &[40, 80, 221, 255]);

    // A missing upload must return MissingUploadedTexture rather than silently reusing a bare
    // `media_id` texture uploaded earlier.
    let mut fresh_renderer = SceneRenderer::new();
    fresh_renderer.ensure_device(gpu.device_key(), gpu.device());
    fresh_renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "shared-vid",
            Yuv420pPlaneData {
                width: 32,
                height: 32,
                y_plane: &y_r,
                u_plane: &u_r,
                v_plane: &v_r,
                y_stride: 32,
                uv_stride: 16,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect("upload bare media_id");
    let err = gpu
        .render_frame_offscreen(&mut fresh_renderer, &project_dir, &two_track_frame, &params)
        .expect_err("multi-clip frame missing composite uploads must fail instead of aliasing");
    assert!(matches!(err, RenderError::MissingUploadedTexture { .. }));
}

#[test]
fn guide_overlay_validation_and_isolated_rgba16float_subrect_rendering() {
    use zonda_doc::EvaluatedScene;
    use zonda_render::{GuideOverlayConfig, GuideRect};

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("guide-edge"), "Guide Edge", "2026-12-15T10:00:00Z")
            .expect("init");
    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();

    let scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "c1".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 100,
        canvas_height: 100,
        output_width: 100,
        output_height: 100,
        background: ColorRgba::from_u8(20, 20, 20, 255),
        layers: Vec::new(),
    };
    let full = ViewportDrawParams::full_target(100, 100, wgpu::TextureFormat::Bgra8Unorm, true);

    // Invalid GuideRect variants fail cleanly with structured errors without panicking.
    for bad_rect in [
        GuideRect {
            x: f32::NAN,
            y: 0.1,
            width: 0.5,
            height: 0.5,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            stroke_px: 2.0,
        },
        GuideRect {
            x: 0.5,
            y: 0.1,
            width: 0.6,
            height: 0.5,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            stroke_px: 2.0,
        },
        GuideRect {
            x: 0.1,
            y: 0.1,
            width: 0.8,
            height: 0.8,
            color: ColorRgba::from_u8(255, 255, 255, 255),
            stroke_px: 0.0,
        },
    ] {
        let cfg = GuideOverlayConfig {
            enabled: true,
            rects: vec![bad_rect],
        };
        assert!(
            gpu.render_scene_offscreen_with_guides(
                &mut renderer,
                &project_dir,
                &scene,
                &full,
                Some(&cfg),
            )
            .is_err()
        );
    }

    // More than 64 guide rects rejected.
    let too_many = GuideOverlayConfig {
        enabled: true,
        rects: vec![
            GuideRect {
                x: 0.1,
                y: 0.1,
                width: 0.8,
                height: 0.8,
                color: ColorRgba::from_u8(0, 255, 255, 255),
                stroke_px: 1.0,
            };
            65
        ],
    };
    assert!(
        gpu.render_scene_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            &full,
            Some(&too_many),
        )
        .is_err()
    );

    // Isolated Rgba16Float linear render with non-zero origin & sub-rect scissor draws guides inside slot only.
    let iso_params = ViewportDrawParams {
        rect: [30.0, 40.0, 100.0, 100.0],
        origin: [10.0, 20.0],
        size: [140, 140],
        scissor: [20, 20, 100, 100],
        format: wgpu::TextureFormat::Rgba16Float,
        srgb_blend: false,
        opacity: 1.0,
    };
    let guides = GuideOverlayConfig::safe_zones([0.05, 0.05, 0.90, 0.90], [0.10, 0.10, 0.80, 0.80]);
    let clean_iso = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &scene, &iso_params)
        .expect("clean iso");
    let guided_iso = gpu
        .render_scene_offscreen_with_guides(
            &mut renderer,
            &project_dir,
            &scene,
            &iso_params,
            Some(&guides),
        )
        .expect("guided iso");

    // Outside scissor (5, 5) must stay transparent (0, 0, 0, 0).
    let outside = (5 * 140 + 5) * 4;
    assert_eq!(&guided_iso.pixels[outside..outside + 4], &[0, 0, 0, 0]);
    // Action-safe left edge at local x = 20 + 5 = 25, y = 20 + 50 = 70 differs from clean_iso.
    let action_off = (70 * 140 + 25) * 4;
    assert_ne!(
        &guided_iso.pixels[action_off..action_off + 4],
        &clean_iso.pixels[action_off..action_off + 4]
    );
}
