use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedFrame, EvaluatedLayer, EvaluatedVideoLayer, MediaStorage, Transform2D,
    init_project_in_dir,
};
use zonda_render::{
    DeviceKey, OffscreenGpu, RenderError, SceneRenderer, ViewportDrawParams, Yuv420pPlaneData,
    YuvColorRange, YuvColorSpace, compare_rgba_images,
};
use zonda_time::Ticks;

fn make_solid_yuv420p(w: u32, h: u32, y: u8, u: u8, v: u8) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let uw = w.div_ceil(2);
    let uh = h.div_ceil(2);
    (
        vec![y; (w * h) as usize],
        vec![u; (uw * uh) as usize],
        vec![v; (uw * uh) as usize],
    )
}

fn single_video_frame(media_id: &str, w: u32, h: u32) -> EvaluatedFrame {
    EvaluatedFrame {
        time: Ticks::ZERO,
        composition_id: "comp-yuv".to_string(),
        page_id: None,
        canvas_width: w,
        canvas_height: h,
        output_width: w,
        output_height: h,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Video(EvaluatedVideoLayer {
            track_id: "track-v1".to_string(),
            clip_id: "clip-1".to_string(),
            media_id: media_id.to_string(),
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/clip.mp4".to_string(),
            source_time: Ticks::ZERO,
            source_width: w,
            source_height: h,
            transform: Transform2D {
                x: (w as f32) * 0.5,
                y: (h as f32) * 0.5,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        })],
    }
}

#[test]
fn planar_yuv420p_bt709_wgsl_converts_accurately_and_supports_format_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("yuv-proj"), "YUV", "2026-12-15T10:00:00Z")
            .expect("init");

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // BT.709 limited-range Red: Y=83, U=110, V=207 -> RGB ≈ (220, 40, 40)
    let (y_p, u_p, v_p) = make_solid_yuv420p(64, 64, 83, 110, 207);
    renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "media-yuv",
            Yuv420pPlaneData {
                width: 64,
                height: 64,
                y_plane: &y_p,
                u_plane: &u_p,
                v_plane: &v_p,
                y_stride: 64,
                uv_stride: 32,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect("upload yuv420p");

    let frame = single_video_frame("media-yuv", 64, 64);
    let bgra_params = ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Bgra8Unorm, true);
    let bgra = gpu
        .render_frame_offscreen(&mut renderer, &project_dir, &frame, &bgra_params)
        .expect("render yuv bgra8");

    // Check center pixel matches BT.709 conversion (220, 40, 40, 255).
    let center = (32 * 64 + 32) * 4;
    assert_eq!(&bgra.pixels[center..center + 4], &[220, 40, 40, 255]);
    assert!(renderer.yuv_pipeline_cached_for(wgpu::TextureFormat::Bgra8Unorm));
    assert_eq!(renderer.cached_yuv_pipeline_count(), 1);

    // Cross-format parity: Rgba16Float (srgb_blend=true and false) matches Bgra8Unorm within tolerance.
    let f16_srgb = gpu
        .render_frame_offscreen(
            &mut renderer,
            &project_dir,
            &frame,
            &ViewportDrawParams::full_target(64, 64, wgpu::TextureFormat::Rgba16Float, true),
        )
        .expect("render yuv f16 srgb");
    let metrics = compare_rgba_images(&bgra, &f16_srgb).expect("compare");
    assert!(
        metrics.max_channel_delta <= 2 || metrics.psnr_db >= 45.0,
        "YUV420P Rgba16Float parity failed: {metrics:?}"
    );
    assert!(renderer.yuv_pipeline_cached_for(wgpu::TextureFormat::Rgba16Float));
    assert_eq!(renderer.cached_yuv_pipeline_count(), 2);

    // Re-uploading same dimensions reuses textures and updates pixels cleanly (BT.709 Blue: Y=86, U=194, V=105 -> ~(40,80,221)).
    let (y_b, u_b, v_b) = make_solid_yuv420p(64, 64, 86, 194, 105);
    renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "media-yuv",
            Yuv420pPlaneData {
                width: 64,
                height: 64,
                y_plane: &y_b,
                u_plane: &u_b,
                v_plane: &v_b,
                y_stride: 64,
                uv_stride: 32,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect("re-upload yuv420p");
    let blue_img = gpu
        .render_frame_offscreen(&mut renderer, &project_dir, &frame, &bgra_params)
        .expect("render updated yuv");
    assert_eq!(&blue_img.pixels[center..center + 4], &[40, 80, 221, 255]);

    // DeviceKey change & release_gpu drop YUV pipelines cleanly.
    let next_key = DeviceKey(gpu.device_key().0.wrapping_add(99));
    assert!(renderer.ensure_device(next_key, gpu.device()));
    assert_eq!(renderer.cached_yuv_pipeline_count(), 0);
    renderer.release_gpu();
    assert!(!renderer.has_gpu_resources());
    assert_eq!(renderer.cached_yuv_pipeline_count(), 0);
}

#[test]
fn adversarial_yuv420p_upload_rejects_bad_dimensions_strides_and_truncated_planes() {
    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // 1. Zero dimensions.
    let err = renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "bad-zero",
            Yuv420pPlaneData {
                width: 0,
                height: 64,
                y_plane: &[],
                u_plane: &[],
                v_plane: &[],
                y_stride: 0,
                uv_stride: 0,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect_err("zero dimensions must fail");
    assert!(matches!(err, RenderError::InvalidDimensions { .. }));

    // 2. Stride smaller than plane width.
    let (y, u, v) = make_solid_yuv420p(32, 32, 128, 128, 128);
    let err = renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "bad-stride",
            Yuv420pPlaneData {
                width: 32,
                height: 32,
                y_plane: &y,
                u_plane: &u,
                v_plane: &v,
                y_stride: 16,
                uv_stride: 16,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect_err("stride < width must fail");
    assert!(matches!(err, RenderError::InvalidBufferLength { .. }));

    // 3. Truncated U/V plane buffer.
    let err = renderer
        .upload_yuv420p(
            gpu.device(),
            gpu.queue(),
            "bad-len",
            Yuv420pPlaneData {
                width: 32,
                height: 32,
                y_plane: &y,
                u_plane: &u[..10],
                v_plane: &v,
                y_stride: 32,
                uv_stride: 16,
                color_space: YuvColorSpace::Bt709,
                color_range: YuvColorRange::Limited,
            },
        )
        .expect_err("truncated u plane must fail");
    assert!(matches!(err, RenderError::InvalidBufferLength { .. }));
}
