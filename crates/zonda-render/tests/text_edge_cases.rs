use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, ExportFormat, TextAlignment,
    TextStyle, Transform2D, init_project_in_dir,
};
use zonda_render::{
    OffscreenGpu, RenderError, SceneRenderer, ViewportDrawParams, inspect_pdf_bytes,
};

fn make_text_scene(
    text: &str,
    language: &str,
    alignment: TextAlignment,
    rotation_deg: f32,
    opacity: f32,
) -> EvaluatedScene {
    EvaluatedScene {
        time_ticks: 0,
        composition_id: "text-edge".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 240,
        canvas_height: 100,
        output_width: 240,
        output_height: 100,
        background: ColorRgba::from_u8(10, 15, 25, 255),
        layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
            layer_id: "t1".to_string(),
            text: text.to_string(),
            language: language.to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 22.0,
                font_weight: 400,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment,
                max_width: Some(200.0),
            },
            transform: Transform2D {
                x: 120.0,
                y: 50.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg,
            },
            opacity,
        })],
    }
}

#[test]
fn text_alignment_rotation_and_opacity_produce_distinct_deterministic_renders() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("align"), "Align", "2026-12-15T14:00:00Z")
            .expect("init");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(240, 100, wgpu::TextureFormat::Bgra8Unorm, true);

    let left = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Left, 0.0, 1.0),
            &params,
        )
        .expect("left");
    let center = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Center, 0.0, 1.0),
            &params,
        )
        .expect("center");
    let right = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Right, 0.0, 1.0),
            &params,
        )
        .expect("right");
    let rotated = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Center, 15.0, 1.0),
            &params,
        )
        .expect("rotated");
    let semi = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Center, 0.0, 0.4),
            &params,
        )
        .expect("semi");

    assert_ne!(left.pixels, center.pixels, "Left vs Center alignment must differ");
    assert_ne!(center.pixels, right.pixels, "Center vs Right alignment must differ");
    assert_ne!(center.pixels, rotated.pixels, "Rotated text must differ from axis-aligned");
    assert_ne!(center.pixels, semi.pixels, "Semi-transparent text must differ from opaque");

    // Re-rendering after release_gpu() produces byte-identical pixels.
    renderer.release_gpu();
    let center_after_release = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &make_text_scene("Hola", "es", TextAlignment::Center, 0.0, 1.0),
            &params,
        )
        .expect("center after release");
    assert_eq!(center.pixels, center_after_release.pixels);
}

#[test]
fn empty_text_layer_renders_clean_background_and_unprepared_text_returns_error() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("empty"), "Empty", "2026-12-15T14:00:00Z")
            .expect("init");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    let params = ViewportDrawParams::full_target(240, 100, wgpu::TextureFormat::Bgra8Unorm, true);

    let empty_scene = make_text_scene("", "en", TextAlignment::Start, 0.0, 1.0);
    let img = gpu
        .render_scene_offscreen(&mut renderer, &project_dir, &empty_scene, &params)
        .expect("empty text renders cleanly");
    assert!(
        img.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&px| px == [10, 15, 25, 255]),
        "empty text layer must leave background untouched"
    );

    // Calling render_into_pass without preparing text returns MissingPreparedText.
    let unprepared_scene = make_text_scene("Unprepared", "en", TextAlignment::Start, 0.0, 1.0);
    renderer.ensure_device(gpu.device_key(), gpu.device());
    renderer.begin_frame();
    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("unprepared-target"),
        size: wgpu::Extent3d {
            width: 240,
            height: 100,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("unprepared-pass"),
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
        let err = renderer
            .render_into_pass(
                gpu.device(),
                gpu.queue(),
                &mut pass,
                &unprepared_scene,
                &ViewportDrawParams::full_target(240, 100, wgpu::TextureFormat::Rgba8Unorm, true),
            )
            .expect_err("unprepared text layer must fail cleanly");
        assert!(
            matches!(err, RenderError::MissingPreparedText { ref layer_id } if layer_id == "t1"),
            "expected MissingPreparedText, got {err:?}"
        );
    }
}

#[test]
fn text_cache_eviction_and_multipage_pdf_export_with_text_layers_work() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("cache"), "Cache", "2026-12-15T14:00:00Z")
            .expect("init");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // Prepare 127 distinct text layers right up to the 128-entry cache threshold, then render a
    // single scene containing 4 new distinct text layers in one pass to prove eviction never drops
    // layers belonging to the active scene.
    for i in 0..127u32 {
        let scene = make_text_scene(
            &format!("Warmup #{i} — ñáéíóú"),
            "es-AR",
            TextAlignment::Center,
            0.0,
            1.0,
        );
        renderer
            .prepare_text_layers(gpu.device(), gpu.queue(), &scene)
            .expect("prepare warmup text layer");
    }

    let multi_text_scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "multi-text-evict".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 240,
        canvas_height: 160,
        output_width: 240,
        output_height: 160,
        background: ColorRgba::from_u8(12, 16, 28, 255),
        layers: (0..4u32)
            .map(|idx| {
                EvaluatedLayer::Text(EvaluatedTextLayer {
                    layer_id: format!("line-{idx}"),
                    text: format!("Active line {idx}: áéíóúñ¿¡"),
                    language: "es".to_string(),
                    style: TextStyle {
                        font_family: "sans-serif".to_string(),
                        font_size: 18.0,
                        font_weight: 400,
                        color: ColorRgba::from_u8(240, 240, 255, 255),
                        alignment: TextAlignment::Center,
                        max_width: Some(220.0),
                    },
                    transform: Transform2D {
                        x: 120.0,
                        y: 25.0 + (idx as f32) * 34.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    opacity: 1.0,
                })
            })
            .collect(),
    };
    let multi_img = gpu
        .render_scene_offscreen(
            &mut renderer,
            &project_dir,
            &multi_text_scene,
            &ViewportDrawParams::full_target(240, 160, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("multi-text scene across cache eviction boundary must render without MissingPreparedText");
    assert!(
        multi_img
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&px| px != [12, 16, 28, 255])
    );

    // Export 2-page bilingual deck to PDF cleanly.
    let scenes = vec![
        make_text_scene("Page 1: English", "en", TextAlignment::Center, 0.0, 1.0),
        make_text_scene("Página 2: Español ¡¿ñ?!", "es", TextAlignment::Center, 0.0, 1.0),
    ];
    let report = gpu
        .export_scenes(
            &mut renderer,
            &project_dir,
            &scenes,
            ExportFormat::Pdf,
            "bilingual.pdf",
        )
        .expect("export bilingual pdf");
    assert_eq!(report.output_paths.len(), 1);
    let pdf_bytes = std::fs::read(&report.output_paths[0]).expect("read pdf");
    let inspected = inspect_pdf_bytes(&pdf_bytes).expect("inspect pdf");
    assert_eq!(inspected.page_count, 2);
}

#[test]
fn scene_exceeding_total_text_cache_byte_budget_fails_with_structured_error() {
    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    // Build 12 distinct large multi-line text layers (~16 MiB each -> > 128 MiB budget) in one scene.
    let big_block = "W ".repeat(420);
    let layers: Vec<EvaluatedLayer> = (0..12u32)
        .map(|idx| {
            EvaluatedLayer::Text(EvaluatedTextLayer {
                layer_id: format!("huge-{idx}"),
                text: format!("{idx}: {big_block}"),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "sans-serif".to_string(),
                    font_size: 120.0,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Left,
                    max_width: Some(3600.0),
                },
                transform: Transform2D {
                    x: 100.0,
                    y: 100.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            })
        })
        .collect();

    let scene = EvaluatedScene {
        time_ticks: 0,
        composition_id: "oom-budget".to_string(),
        page_id: "p1".to_string(),
        canvas_width: 256,
        canvas_height: 256,
        output_width: 256,
        output_height: 256,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers,
    };

    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &scene)
        .expect_err("scene exceeding total GPU text texture byte budget must fail cleanly");
    assert!(
        matches!(err, RenderError::TextLayoutExceededLimits { .. }),
        "expected TextLayoutExceededLimits, got {err:?}"
    );
}
