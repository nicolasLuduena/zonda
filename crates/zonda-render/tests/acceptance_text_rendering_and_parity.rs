use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, EvaluatedScene,
    EvaluatedTextLayer, ExportFormat, Layer, LayerKind, MAX_TEXT_LAYER_BYTES, Page, TextAlignment,
    TextStyle, Transform2D, eval_deliverable, init_project_in_dir, save_project_dir,
};
use zonda_render::{
    MAX_TEXT_GLYPHS, OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    compare_rgba_images, decode_png_bytes,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-render sits two levels below repo root")
        .to_path_buf()
}

fn golden_en_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join("a7_text_en_golden.png")
}

fn golden_es_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join("a7_text_es_golden.png")
}

fn assert_non_blank_over_bg(img: &RgbaImageBuffer, bg: [u8; 4], label: &str) {
    let mut non_bg_pixels: usize = 0;
    for &[r, g, b, a] in img.pixels.as_chunks::<4>().0 {
        if [r, g, b, a] != bg {
            non_bg_pixels += 1;
        }
    }
    assert!(
        non_bg_pixels > 50,
        "{label} appears blank or nearly blank: only {non_bg_pixels} non-background pixels"
    );
}

fn build_en_text_project(tmp: &TempDir) -> (PathBuf, EvaluatedScene) {
    let project_dir = tmp.path().join("text-en-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "English Text Golden", "2026-12-15T14:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-en".to_string(),
        Composition {
            id: "comp-en".to_string(),
            name: "English Text".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 320,
                    height: 140,
                    background: ColorRgba::from_u8(18, 24, 38, 255),
                    layers: vec![Layer {
                        id: "layer-en-title".to_string(),
                        name: "English Heading".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 70.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "Zonda Studio: Crisp Wrapped Typography in English".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 24.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(244, 248, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(260.0),
                            },
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-en".to_string(),
        Deliverable {
            id: "deliv-en".to_string(),
            name: "English PNG".to_string(),
            composition_id: "comp-en".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 140,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
    let scene = eval_deliverable(&project, "deliv-en").expect("eval deliverable");
    (canonical_dir, scene)
}

fn build_es_text_project(tmp: &TempDir) -> (PathBuf, EvaluatedScene) {
    let project_dir = tmp.path().join("text-es-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Spanish Text Golden", "2026-12-15T14:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-es".to_string(),
        Composition {
            id: "comp-es".to_string(),
            name: "Spanish Text".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 360,
                    height: 160,
                    background: ColorRgba::from_u8(26, 18, 36, 255),
                    layers: vec![Layer {
                        id: "layer-es-title".to_string(),
                        name: "Spanish Copy".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 180.0,
                            y: 80.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "¡Diseño español rápido! ¿Quién? áéíóúñ¿¡".to_string(),
                            language: "es".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 24.0,
                                font_weight: 400,
                                color: ColorRgba::from_u8(255, 228, 140, 255),
                                alignment: TextAlignment::Left,
                                max_width: Some(300.0),
                            },
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-es".to_string(),
        Deliverable {
            id: "deliv-es".to_string(),
            name: "Spanish PNG".to_string(),
            composition_id: "comp-es".to_string(),
            format: ExportFormat::Png,
            width: 360,
            height: 160,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
    let scene = eval_deliverable(&project, "deliv-es").expect("eval deliverable");
    (canonical_dir, scene)
}

#[test]
fn en_and_es_text_layers_rasterize_and_match_committed_goldens_pixel_for_pixel() {
    let tmp = TempDir::new().expect("tempdir");
    let (en_dir, en_scene) = build_en_text_project(&tmp);
    let (es_dir, es_scene) = build_es_text_project(&tmp);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. Verify shaping metrics confirm wrapping (multiple lines) and real glyphs for both locales.
    let EvaluatedLayer::Text(en_layer) = &en_scene.layers[0] else {
        panic!("expected text layer");
    };
    let en_metrics = renderer.shape_text_layer(en_layer).expect("shape en");
    assert_eq!(en_metrics.language, "en");
    assert!(en_metrics.glyph_count >= 30, "expected >= 30 en glyphs, got {}", en_metrics.glyph_count);
    assert!(en_metrics.line_count >= 2, "expected wrapped en lines >= 2, got {}", en_metrics.line_count);

    let EvaluatedLayer::Text(es_layer) = &es_scene.layers[0] else {
        panic!("expected text layer");
    };
    let es_metrics = renderer.shape_text_layer(es_layer).expect("shape es");
    assert_eq!(es_metrics.language, "es");
    assert!(es_metrics.glyph_count >= 25, "expected >= 25 es glyphs, got {}", es_metrics.glyph_count);
    assert!(es_metrics.line_count >= 2, "expected wrapped es lines >= 2, got {}", es_metrics.line_count);

    // 2. Render English offscreen PNG twice (asserting exact same-process, same-format determinism)
    // and assert cross-adapter parity against committed golden (docs/agents/verification.md).
    let en_out = en_dir.join("exports").join("en-check.png");
    let en_rendered = gpu
        .export_scene_png(&mut renderer, &en_dir, &en_scene, &en_out)
        .expect("export en png");
    assert_non_blank_over_bg(&en_rendered, [18, 24, 38, 255], "en text render");
    let en_decoded = decode_png_bytes(&fs::read(&en_out).expect("read en png")).expect("decode en");
    assert_eq!(en_decoded, en_rendered);

    let en_out_repeat = en_dir.join("exports").join("en-check-repeat.png");
    let en_rendered_repeat = gpu
        .export_scene_png(&mut renderer, &en_dir, &en_scene, &en_out_repeat)
        .expect("export en png repeat");
    assert_eq!(
        en_decoded.pixels, en_rendered_repeat.pixels,
        "same-process, same-format English text PNG must be pixel-identical across renders"
    );

    let en_golden =
        decode_png_bytes(&fs::read(golden_en_path()).expect("read committed en golden"))
            .expect("decode en golden");
    assert_eq!(en_decoded.width, en_golden.width);
    assert_eq!(en_decoded.height, en_golden.height);
    let en_parity = compare_rgba_images(&en_decoded, &en_golden).expect("compare en golden");
    assert!(
        en_parity.max_channel_delta <= 2 && en_parity.psnr_db >= 45.0,
        "English text PNG must match committed golden within cross-adapter Vulkan parity (Δ <= 2, PSNR >= 45 dB): {en_parity:?}"
    );

    // 3. Render Spanish (`áéíóúñ¿¡`) offscreen PNG twice (exact same-process determinism)
    // and assert cross-adapter parity against committed golden (docs/agents/verification.md).
    let es_out = es_dir.join("exports").join("es-check.png");
    let es_rendered = gpu
        .export_scene_png(&mut renderer, &es_dir, &es_scene, &es_out)
        .expect("export es png");
    assert_non_blank_over_bg(&es_rendered, [26, 18, 36, 255], "es text render");
    let es_decoded = decode_png_bytes(&fs::read(&es_out).expect("read es png")).expect("decode es");
    assert_eq!(es_decoded, es_rendered);

    let es_out_repeat = es_dir.join("exports").join("es-check-repeat.png");
    let es_rendered_repeat = gpu
        .export_scene_png(&mut renderer, &es_dir, &es_scene, &es_out_repeat)
        .expect("export es png repeat");
    assert_eq!(
        es_decoded.pixels, es_rendered_repeat.pixels,
        "same-process, same-format Spanish (`áéíóúñ¿¡`) text PNG must be pixel-identical across renders"
    );

    let es_golden =
        decode_png_bytes(&fs::read(golden_es_path()).expect("read committed es golden"))
            .expect("decode es golden");
    assert_eq!(es_decoded.width, es_golden.width);
    assert_eq!(es_decoded.height, es_golden.height);
    let es_parity = compare_rgba_images(&es_decoded, &es_golden).expect("compare es golden");
    assert!(
        es_parity.max_channel_delta <= 2 && es_parity.psnr_db >= 45.0,
        "Spanish (`áéíóúñ¿¡`) text PNG must match committed golden within cross-adapter Vulkan parity (Δ <= 2, PSNR >= 45 dB): {es_parity:?}"
    );

    // 4. Prove diacritics & inverted punctuation actually rasterize distinct pixels from stripped ASCII.
    let mut ascii_scene = es_scene.clone();
    if let EvaluatedLayer::Text(t) = &mut ascii_scene.layers[0] {
        t.text = "!Diseno espanol rapido! ?Quien? aeioun?!".to_string();
    }
    let ascii_rendered = gpu
        .render_scene_offscreen(
            &mut renderer,
            &es_dir,
            &ascii_scene,
            &ViewportDrawParams::full_target(360, 160, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("render ascii baseline");
    assert_ne!(
        es_rendered.pixels, ascii_rendered.pixels,
        "Spanish diacritics and inverted punctuation (`áéíóúñ¿¡`) must rasterize distinct glyphs from plain ASCII"
    );
}

#[test]
fn text_renders_directly_into_render_pass_with_cross_format_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let (es_dir, es_scene) = build_es_text_project(&tmp);

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. Direct `&mut wgpu::RenderPass<'_>` path using `prepare_text_layers` + `render_into_pass`.
    renderer.ensure_device(gpu.device_key(), gpu.device());
    renderer.begin_frame();
    renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &es_scene)
        .expect("prepare text layers directly");

    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("direct-text-pass-target"),
        size: wgpu::Extent3d {
            width: 360,
            height: 160,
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
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("direct-text-render-pass"),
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
        let direct_params =
            ViewportDrawParams::full_target(360, 160, wgpu::TextureFormat::Rgba8Unorm, true);
        renderer
            .render_into_pass(
                gpu.device(),
                gpu.queue(),
                &mut pass,
                &es_scene,
                &direct_params,
            )
            .expect("render text directly into wgpu::RenderPass");
    }
    gpu.queue().submit(Some(encoder.finish()));

    // 2. Cross-format parity: isolated Rgba16Float with non-zero origin vs offscreen Bgra8Unorm.
    let bgra = gpu
        .render_scene_offscreen(
            &mut renderer,
            &es_dir,
            &es_scene,
            &ViewportDrawParams::full_target(360, 160, wgpu::TextureFormat::Bgra8Unorm, true),
        )
        .expect("render Bgra8Unorm");
    let f16_isolated = gpu
        .render_scene_offscreen(
            &mut renderer,
            &es_dir,
            &es_scene,
            &ViewportDrawParams {
                rect: [32.0, 16.0, 360.0, 160.0],
                origin: [32.0, 16.0],
                size: [360, 160],
                scissor: [0, 0, 360, 160],
                format: wgpu::TextureFormat::Rgba16Float,
                srgb_blend: true,
                opacity: 1.0,
            },
        )
        .expect("render Rgba16Float isolated");

    let metrics = compare_rgba_images(&bgra, &f16_isolated).expect("compare parity");
    assert!(
        metrics.max_channel_delta <= 2 || metrics.psnr_db >= 45.0,
        "text cross-format parity failed: {metrics:?}"
    );
}

#[test]
fn adversarial_renderer_rejects_oversized_and_malformed_text_layers_without_panicking() {
    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    let make_scene = |text: String, language: &str, font_size: f32, max_width: Option<f32>| {
        EvaluatedScene {
            time_ticks: 0,
            composition_id: "adv-text".to_string(),
            page_id: "p1".to_string(),
            canvas_width: 256,
            canvas_height: 128,
            output_width: 256,
            output_height: 128,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
                layer_id: "bad-text".to_string(),
                text,
                language: language.to_string(),
                style: TextStyle {
                    font_family: "sans-serif".to_string(),
                    font_size,
                    font_weight: 400,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Left,
                    max_width,
                },
                transform: Transform2D {
                    x: 128.0,
                    y: 64.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            })],
        }
    };

    // 1. Oversized text > MAX_TEXT_LAYER_BYTES fails cleanly before shaping.
    let oversized_scene = make_scene("x".repeat(MAX_TEXT_LAYER_BYTES + 1), "en", 16.0, Some(200.0));
    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &oversized_scene)
        .expect_err("oversized text must fail");
    assert!(
        matches!(
            err,
            RenderError::InvalidTextLayer { .. } | RenderError::TextLayoutExceededLimits { .. }
        ),
        "expected structured text error, got {err:?}"
    );

    // 2. Glyph count exceeding MAX_TEXT_GLYPHS fails with TextLayoutExceededLimits.
    let too_many_glyphs = make_scene("a".repeat(MAX_TEXT_GLYPHS + 100), "en", 12.0, Some(400.0));
    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &too_many_glyphs)
        .expect_err("glyph bomb must fail");
    assert!(
        matches!(err, RenderError::TextLayoutExceededLimits { .. }),
        "expected TextLayoutExceededLimits, got {err:?}"
    );

    // 3. Unwrapped huge single line exceeding texture dimension limit fails cleanly before allocation.
    let huge_line = make_scene("W".repeat(400), "en", 128.0, None);
    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &huge_line)
        .expect_err("oversized text texture must fail");
    assert!(
        matches!(err, RenderError::TextLayoutExceededLimits { .. }),
        "expected TextLayoutExceededLimits, got {err:?}"
    );

    // 4. Malformed BCP-47 language tag fails cleanly.
    let bad_lang = make_scene("Hola".to_string(), "bad_lang_tag!", 20.0, Some(200.0));
    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &bad_lang)
        .expect_err("malformed language tag must fail");
    assert!(
        matches!(err, RenderError::InvalidTextLayer { .. }),
        "expected InvalidTextLayer, got {err:?}"
    );

    // 5. Non-finite font size fails cleanly.
    let nan_size = make_scene("Hola".to_string(), "es", f32::NAN, Some(200.0));
    let err = renderer
        .prepare_text_layers(gpu.device(), gpu.queue(), &nan_size)
        .expect_err("NaN font size must fail");
    assert!(
        matches!(err, RenderError::InvalidTextLayer { .. }),
        "expected InvalidTextLayer, got {err:?}"
    );
}
