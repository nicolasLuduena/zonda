use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CAPTION_STYLE_EXT_SCHEMA_VERSION,
    CaptionAnimationMode, CaptionEasing, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionScaleCurve, CaptionShadowStyle, CaptionStyle, CaptionTrackStyle, CaptionWordState, Clip,
    ColorRgba, Composition, CompositionKind, EvaluatedCaptionLayer, EvaluatedCaptionWord,
    EvaluatedFrame, EvaluatedLayer, TextAlignment, Timeline, Track, TrackKind, TranscriptDocument,
    TranscriptWord, Transform2D, eval, init_project_in_dir, save_project_dir,
    save_transcript_asset, write_caption_styles_ext,
};
use zonda_render::{
    OffscreenGpu, RenderError, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    compare_rgba_images, decode_png_bytes, encode_png_bytes,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms ticks")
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

fn count_non_bg_pixels(img: &RgbaImageBuffer, bg: [u8; 4]) -> usize {
    img.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|&&px| px != bg)
        .count()
}

fn count_diff_pixels(a: &RgbaImageBuffer, b: &RgbaImageBuffer) -> usize {
    assert_eq!(a.width, b.width);
    assert_eq!(a.height, b.height);
    a.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0.iter())
        .filter(|(pa, pb)| pa != pb)
        .count()
}

fn style_for_mode(mode: CaptionAnimationMode) -> CaptionStyle {
    match mode {
        CaptionAnimationMode::Karaoke => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: ColorRgba::from_u8(248, 250, 252, 255),
            active_color: ColorRgba::from_u8(250, 204, 21, 255),
            spoken_color: ColorRgba::from_u8(253, 224, 71, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.06,
                settle_scale: 1.03,
                peak_at: 0.30,
                easing: CaptionEasing::EaseOutCubic,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::Phrase,
                color: ColorRgba::from_u8(15, 23, 42, 220),
                padding_x: 12.0,
                padding_y: 6.0,
                corner_radius: 10.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: ColorRgba::from_u8(10, 14, 26, 255),
                width_px: 2.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: ColorRgba::from_u8(0, 0, 0, 180),
                offset_x: 0.0,
                offset_y: 2.0,
                blur_px: 2.0,
            }),
        },
        CaptionAnimationMode::WordHighlight => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: ColorRgba::from_u8(241, 245, 249, 255),
            active_color: ColorRgba::from_u8(255, 255, 255, 255),
            spoken_color: ColorRgba::from_u8(241, 245, 249, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.08,
                settle_scale: 1.05,
                peak_at: 0.25,
                easing: CaptionEasing::EaseOutCubic,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::ActiveWord,
                color: ColorRgba::from_u8(230, 45, 58, 235),
                padding_x: 8.0,
                padding_y: 4.0,
                corner_radius: 8.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: ColorRgba::from_u8(10, 14, 26, 255),
                width_px: 2.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: ColorRgba::from_u8(0, 0, 0, 180),
                offset_x: 0.0,
                offset_y: 2.0,
                blur_px: 2.0,
            }),
        },
        CaptionAnimationMode::Pop => CaptionStyle {
            mode,
            font_family: "Liberation Sans".to_string(),
            font_size: Some(26.0),
            font_weight: 700,
            active_font_weight: 700,
            alignment: TextAlignment::Center,
            max_width: Some(360.0),
            max_words_per_line: 4,
            max_gap_ticks: None,
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(56, 189, 248, 255),
            spoken_color: ColorRgba::from_u8(203, 213, 225, 255),
            scale_curve: CaptionScaleCurve {
                base_scale: 1.0,
                peak_scale: 1.32,
                settle_scale: 1.14,
                peak_at: 0.28,
                easing: CaptionEasing::SpringPop,
            },
            background_pill: Some(CaptionPillStyle {
                scope: CaptionPillScope::ActiveWord,
                color: ColorRgba::from_u8(30, 27, 75, 224),
                padding_x: 10.0,
                padding_y: 5.0,
                corner_radius: 10.0,
            }),
            outline: Some(CaptionOutlineStyle {
                color: ColorRgba::from_u8(9, 13, 22, 255),
                width_px: 3.0,
            }),
            shadow: Some(CaptionShadowStyle {
                color: ColorRgba::from_u8(0, 0, 0, 204),
                offset_x: 0.0,
                offset_y: 3.0,
                blur_px: 3.0,
            }),
        },
    }
}

fn build_caption_project(
    tmp: &TempDir,
    folder: &str,
    language: &str,
    bg: [u8; 4],
    words: &[(&str, i64, i64)],
    style: CaptionStyle,
) -> (PathBuf, zonda_doc::Project) {
    let dir = tmp.path().join(folder);
    let (canonical_dir, mut project) =
        init_project_in_dir(&dir, "Animated Caption Golden", "2026-12-15T14:00:00Z")
            .expect("init project");

    let transcript_words: Vec<TranscriptWord> = words
        .iter()
        .enumerate()
        .map(|(i, (text, start_ms, end_ms))| TranscriptWord {
            index: i as u32,
            text: (*text).to_string(),
            start: ms(*start_ms),
            end: ms(*end_ms),
            confidence_bps: Some(9_900),
        })
        .collect();
    let transcript_doc = TranscriptDocument {
        schema_version: 1,
        id: "tx-cap".to_string(),
        source_media_id: None,
        language: language.to_string(),
        words: transcript_words,
    };
    let asset =
        save_transcript_asset(&canonical_dir, &transcript_doc, None).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset.clone());

    let clips: Vec<Clip> = transcript_doc
        .words
        .iter()
        .map(|w| Clip {
            id: format!("cap-{}", w.index),
            name: w.text.clone(),
            media_id: asset.id.clone(),
            timeline_in: w.start,
            duration: w.end.checked_sub(w.start).expect("dur"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D {
                x: 200.0,
                y: 80.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        })
        .collect();

    project.compositions.insert(
        "comp-cap".to_string(),
        Composition {
            id: "comp-cap".to_string(),
            name: "Animated Captions".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 400,
                    height: 160,
                    background: ColorRgba::from_u8(bg[0], bg[1], bg[2], bg[3]),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(3_000),
                    tracks: vec![Track {
                        id: "track-captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips,
                    }],
                },
            },
        },
    );

    let mut comp_tracks = BTreeMap::new();
    comp_tracks.insert(
        "track-captions".to_string(),
        CaptionTrackStyle {
            track_style: Some(AppliedCaptionStyleRef {
                preset_id: None,
                plugin_id: None,
                style,
            }),
            clip_styles: BTreeMap::new(),
        },
    );
    let mut tracks = BTreeMap::new();
    tracks.insert("comp-cap".to_string(), comp_tracks);
    write_caption_styles_ext(
        &mut project,
        &AppliedCaptionStylesExt {
            schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            tracks,
        },
    )
    .expect("write caption styles ext");

    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

fn verify_or_update_golden(rendered: &RgbaImageBuffer, golden_name: &str) {
    let path = snapshot_path(golden_name);
    if std::env::var("ZONDA_UPDATE_GOLDENS").ok().as_deref() == Some("1") {
        let png = encode_png_bytes(rendered).expect("encode golden png");
        fs::write(&path, png).expect("write golden png");
        return;
    }
    let golden =
        decode_png_bytes(&fs::read(&path).unwrap_or_else(|e| {
            panic!("failed to read committed golden {}: {e}", path.display())
        }))
        .expect("decode committed golden");
    assert_eq!(rendered.width, golden.width);
    assert_eq!(rendered.height, golden.height);
    let parity = compare_rgba_images(rendered, &golden).expect("compare golden parity");
    assert!(
        parity.max_channel_delta <= 2 && parity.psnr_db >= 45.0,
        "rendered caption frame did not match committed golden {golden_name} within cross-adapter Vulkan parity (Δ <= 2, PSNR >= 45 dB): {parity:?}"
    );
}

#[test]
fn en_and_es_animated_captions_render_distinct_word_frames_and_match_committed_goldens() {
    let tmp = TempDir::new().expect("tempdir");
    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();

    // 1. English (`en`) word-highlight at two distinct word timestamps (word 0 vs word 2).
    let en_bg = [18, 24, 38, 255];
    let (en_dir, en_project) = build_caption_project(
        &tmp,
        "cap-en-highlight",
        "en",
        en_bg,
        &[
            ("Zonda", 0, 500),
            ("makes", 500, 1000),
            ("captions", 1000, 1500),
            ("shine!", 1500, 2000),
        ],
        style_for_mode(CaptionAnimationMode::WordHighlight),
    );

    let en_f1 = eval(&en_project, "comp-cap", ms(150)).expect("eval en t1");
    let en_f2 = eval(&en_project, "comp-cap", ms(1200)).expect("eval en t2");

    let EvaluatedLayer::Caption(en_cap1) = &en_f1.layers[0] else {
        panic!("expected EvaluatedLayer::Caption for en t1");
    };
    let en_metrics = renderer.shape_caption_layer(en_cap1).expect("shape en");
    assert_eq!(en_metrics.language, "en");
    assert!(en_metrics.glyph_count >= 18);
    assert_eq!(en_cap1.active_word_index, Some(0));

    let en_out1 = en_dir.join("exports").join("en-t1.png");
    let en_img1 = gpu
        .export_frame_png(&mut renderer, &en_dir, &en_f1, &en_out1)
        .expect("export en t1 png");
    let en_decoded1 = decode_png_bytes(&fs::read(&en_out1).expect("read en t1")).expect("decode");
    assert_eq!(en_decoded1, en_img1);
    assert!(count_non_bg_pixels(&en_img1, en_bg) > 300);

    // Exact same-process, same-format pixel equality on repeat render.
    let en_out1_rep = en_dir.join("exports").join("en-t1-repeat.png");
    let en_img1_rep = gpu
        .export_frame_png(&mut renderer, &en_dir, &en_f1, &en_out1_rep)
        .expect("export en t1 repeat");
    assert_eq!(
        en_img1.pixels, en_img1_rep.pixels,
        "same-process, same-format English caption PNG must be pixel-identical"
    );

    let en_out2 = en_dir.join("exports").join("en-t2.png");
    let en_img2 = gpu
        .export_frame_png(&mut renderer, &en_dir, &en_f2, &en_out2)
        .expect("export en t2 png");
    assert!(count_non_bg_pixels(&en_img2, en_bg) > 300);

    let en_diff = count_diff_pixels(&en_img1, &en_img2);
    assert!(
        en_diff > 400,
        "two distinct English word timestamps must render visually distinct highlighted frames (got {en_diff} differing pixels)"
    );

    verify_or_update_golden(&en_img1, "p7_caption_en_t1_golden.png");
    verify_or_update_golden(&en_img2, "p7_caption_en_t2_golden.png");

    // 2. Spanish (`es` including `áéíóúñ¿¡`) pop animation at two distinct word timestamps (word 0 vs word 2).
    let es_bg = [26, 18, 36, 255];
    let (es_dir, es_project) = build_caption_project(
        &tmp,
        "cap-es-pop",
        "es",
        es_bg,
        &[
            ("¡Diseño", 0, 500),
            ("rápido", 500, 1000),
            ("áéíóúñ¿¡", 1000, 1500),
            ("español!", 1500, 2000),
        ],
        style_for_mode(CaptionAnimationMode::Pop),
    );

    // t1 = 140ms (28% peak of "¡Diseño"), t2 = 1140ms (28% peak of "áéíóúñ¿¡")
    let es_f1 = eval(&es_project, "comp-cap", ms(140)).expect("eval es t1");
    let es_f2 = eval(&es_project, "comp-cap", ms(1140)).expect("eval es t2");

    let EvaluatedLayer::Caption(es_cap2) = &es_f2.layers[0] else {
        panic!("expected EvaluatedLayer::Caption for es t2");
    };
    let es_metrics = renderer.shape_caption_layer(es_cap2).expect("shape es");
    assert_eq!(es_metrics.language, "es");
    assert!(es_metrics.glyph_count >= 20);
    assert_eq!(es_cap2.active_word_index, Some(2));

    let es_out1 = es_dir.join("exports").join("es-t1.png");
    let es_img1 = gpu
        .export_frame_png(&mut renderer, &es_dir, &es_f1, &es_out1)
        .expect("export es t1 png");
    let es_out2 = es_dir.join("exports").join("es-t2.png");
    let es_img2 = gpu
        .export_frame_png(&mut renderer, &es_dir, &es_f2, &es_out2)
        .expect("export es t2 png");

    // Same-process exact pixel equality on repeat render.
    let es_out2_rep = es_dir.join("exports").join("es-t2-repeat.png");
    let es_img2_rep = gpu
        .export_frame_png(&mut renderer, &es_dir, &es_f2, &es_out2_rep)
        .expect("export es t2 repeat");
    assert_eq!(
        es_img2.pixels, es_img2_rep.pixels,
        "same-process, same-format Spanish caption PNG must be pixel-identical"
    );

    let es_diff = count_diff_pixels(&es_img1, &es_img2);
    assert!(
        es_diff > 400,
        "two distinct Spanish word timestamps must render visually distinct popped frames (got {es_diff} differing pixels)"
    );

    // Prove Spanish diacritics & inverted punctuation (`áéíóúñ¿¡`) rasterize distinct pixels from stripped ASCII.
    let (ascii_dir, ascii_project) = build_caption_project(
        &tmp,
        "cap-es-ascii",
        "es",
        es_bg,
        &[
            ("!Diseno", 0, 500),
            ("rapido", 500, 1000),
            ("aeioun?!", 1000, 1500),
            ("espanol!", 1500, 2000),
        ],
        style_for_mode(CaptionAnimationMode::Pop),
    );
    let ascii_f2 = eval(&ascii_project, "comp-cap", ms(1140)).expect("eval ascii t2");
    let ascii_img2 = gpu
        .render_frame_rgba(&mut renderer, &ascii_dir, &ascii_f2)
        .expect("render ascii baseline");
    assert_ne!(
        es_img2.pixels, ascii_img2.pixels,
        "Spanish diacritics and inverted punctuation (`áéíóúñ¿¡`) must rasterize distinct glyphs from plain ASCII"
    );

    verify_or_update_golden(&es_img1, "p7_caption_es_t1_golden.png");
    verify_or_update_golden(&es_img2, "p7_caption_es_t2_golden.png");

    // 3. Karaoke progressive sweep: two intra-word timestamps (20% vs 80% of the same active word)
    // AND two distinct word timestamps produce distinct frames.
    let (kar_dir, kar_project) = build_caption_project(
        &tmp,
        "cap-karaoke",
        "en",
        en_bg,
        &[
            ("Sing", 0, 600),
            ("every", 600, 1200),
            ("word", 1200, 1800),
            ("live!", 1800, 2400),
        ],
        style_for_mode(CaptionAnimationMode::Karaoke),
    );
    let kar_early = eval(&kar_project, "comp-cap", ms(720)).expect("karaoke 20% of word 1");
    let kar_late = eval(&kar_project, "comp-cap", ms(1080)).expect("karaoke 80% of word 1");
    let kar_w2 = eval(&kar_project, "comp-cap", ms(1500)).expect("karaoke word 2");

    let img_kar_early = gpu
        .render_frame_rgba(&mut renderer, &kar_dir, &kar_early)
        .expect("render karaoke early");
    let img_kar_late = gpu
        .render_frame_rgba(&mut renderer, &kar_dir, &kar_late)
        .expect("render karaoke late");
    let img_kar_w2 = gpu
        .render_frame_rgba(&mut renderer, &kar_dir, &kar_w2)
        .expect("render karaoke word 2");

    assert!(
        count_diff_pixels(&img_kar_early, &img_kar_late) > 50,
        "karaoke progressive sweep must visually advance across an active word between 20% and 80%"
    );
    assert!(
        count_diff_pixels(&img_kar_early, &img_kar_w2) > 100,
        "karaoke frames at different active words must be visually distinct"
    );

    // 4. Cross-format parity (`Rgba16Float` isolated non-zero origin vs `Bgra8Unorm`).
    let f16_isolated = gpu
        .render_frame_offscreen(
            &mut renderer,
            &es_dir,
            &es_f2,
            &ViewportDrawParams {
                rect: [24.0, 12.0, 400.0, 160.0],
                origin: [24.0, 12.0],
                size: [400, 160],
                scissor: [0, 0, 400, 160],
                format: wgpu::TextureFormat::Rgba16Float,
                srgb_blend: true,
                opacity: 1.0,
            },
        )
        .expect("render Rgba16Float isolated caption");
    let parity = compare_rgba_images(&es_img2, &f16_isolated).expect("compare cross-format");
    assert!(
        parity.max_channel_delta <= 2 || parity.psnr_db >= 45.0,
        "caption cross-format parity failed: {parity:?}"
    );
}

#[test]
fn adversarial_renderer_rejects_malformed_caption_layers_without_panicking() {
    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());
    let tmp = TempDir::new().expect("tempdir");

    // 1. Mid-UTF-8 char boundary in `word.byte_start..word.byte_end` fails cleanly without panicking.
    let spanish = "¡Diseño".to_string();
    let bad_utf8_frame = EvaluatedFrame {
        time: ms(100),
        composition_id: "adv-cap".to_string(),
        page_id: None,
        canvas_width: 320,
        canvas_height: 120,
        output_width: 320,
        output_height: 120,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Caption(EvaluatedCaptionLayer {
            track_id: "track-bad".to_string(),
            active_clip_id: Some("cap-0".to_string()),
            active_word_index: Some(0),
            full_text: spanish.clone(),
            language: "es".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 24.0,
            alignment: TextAlignment::Center,
            max_width: Some(280.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(250, 204, 21, 255),
            spoken_color: ColorRgba::from_u8(255, 255, 255, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![EvaluatedCaptionWord {
                clip_id: "cap-0".to_string(),
                word_index: 0,
                text: spanish,
                byte_start: 1, // inside 2-byte '¡'
                byte_end: 3,
                state: CaptionWordState::Active,
                timeline_in: Ticks::ZERO,
                duration: ms(400),
                elapsed_ticks: ms(100),
                progress_bps: 2_500,
                progress: 0.25,
                scale: 1.2,
                color: ColorRgba::from_u8(250, 204, 21, 255),
                font_weight: 700,
            }],
            transform: Transform2D {
                x: 160.0,
                y: 60.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        })],
    };

    let err = renderer
        .prepare_frame_images_from_project(gpu.device(), gpu.queue(), tmp.path(), &bad_utf8_frame)
        .expect_err("mid-UTF-8 byte span must fail cleanly");
    assert!(matches!(err, RenderError::InvalidTextLayer { .. }));

    // 2. Non-finite scale / out-of-bounds scale fails cleanly.
    let mut bad_scale_frame = bad_utf8_frame.clone();
    if let EvaluatedLayer::Caption(ref mut c) = bad_scale_frame.layers[0] {
        c.words[0].byte_start = 0;
        c.words[0].byte_end = c.full_text.len();
        c.words[0].scale = f32::NAN;
    }
    let err2 = renderer
        .prepare_frame_images_from_project(gpu.device(), gpu.queue(), tmp.path(), &bad_scale_frame)
        .expect_err("NaN scale must fail cleanly");
    assert!(matches!(err2, RenderError::InvalidTextLayer { .. }));
}
