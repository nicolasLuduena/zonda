use std::collections::BTreeMap;

use tempfile::TempDir;
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CAPTION_STYLE_EXT_NAMESPACE,
    CAPTION_STYLE_EXT_SCHEMA_VERSION, CaptionAnimationMode, CaptionEasing, CaptionOutlineStyle,
    CaptionPillScope, CaptionPillStyle, CaptionScaleCurve, CaptionShadowStyle, CaptionStyle,
    CaptionTrackStyle, CaptionWordState, Clip, ColorRgba, Composition, CompositionKind,
    EvaluatedLayer, Project, TextAlignment, Timeline, Track, TrackKind, TranscriptDocument,
    TranscriptWord, Transform2D, eval, init_project_in_dir, load_project_dir,
    progress_bps_from_ticks, read_caption_styles_ext, save_project_dir, save_transcript_asset,
    write_caption_styles_ext,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms ticks")
}

fn sample_caption_style(mode: CaptionAnimationMode) -> CaptionStyle {
    CaptionStyle {
        mode,
        font_family: "Liberation Sans".to_string(),
        font_size: Some(28.0),
        font_weight: 700,
        active_font_weight: 700,
        alignment: TextAlignment::Center,
        max_width: Some(360.0),
        max_words_per_line: 3,
        max_gap_ticks: Some(ms(500)),
        base_color: ColorRgba::from_u8(240, 244, 248, 255),
        active_color: ColorRgba::from_u8(250, 204, 21, 255),
        spoken_color: match mode {
            CaptionAnimationMode::Karaoke => ColorRgba::from_u8(253, 224, 71, 255),
            CaptionAnimationMode::WordHighlight | CaptionAnimationMode::Pop => {
                ColorRgba::from_u8(240, 244, 248, 255)
            }
        },
        scale_curve: CaptionScaleCurve {
            base_scale: 1.0,
            peak_scale: if mode == CaptionAnimationMode::Pop {
                1.30
            } else {
                1.08
            },
            settle_scale: if mode == CaptionAnimationMode::Pop {
                1.14
            } else {
                1.04
            },
            peak_at: 0.25,
            easing: if mode == CaptionAnimationMode::Pop {
                CaptionEasing::SpringPop
            } else {
                CaptionEasing::EaseOutCubic
            },
        },
        background_pill: Some(CaptionPillStyle {
            scope: if mode == CaptionAnimationMode::Karaoke {
                CaptionPillScope::Phrase
            } else {
                CaptionPillScope::ActiveWord
            },
            color: ColorRgba::from_u8(20, 24, 40, 220),
            padding_x: 10.0,
            padding_y: 5.0,
            corner_radius: 8.0,
        }),
        outline: Some(CaptionOutlineStyle {
            color: ColorRgba::from_u8(10, 12, 20, 255),
            width_px: 2.0,
        }),
        shadow: Some(CaptionShadowStyle {
            color: ColorRgba::from_u8(0, 0, 0, 180),
            offset_x: 0.0,
            offset_y: 2.0,
            blur_px: 2.0,
        }),
    }
}

fn build_timed_caption_project(
    tmp: &TempDir,
    language: &str,
    words: &[(&str, i64, i64)],
) -> (std::path::PathBuf, Project) {
    let dir = tmp.path().join("caption-eval-project");
    let (canonical_dir, mut project) =
        init_project_in_dir(&dir, "Caption Eval Project", "2026-12-15T12:00:00Z")
            .expect("init project");

    let transcript_words: Vec<TranscriptWord> = words
        .iter()
        .enumerate()
        .map(|(i, (text, start_ms, end_ms))| TranscriptWord {
            index: i as u32,
            text: (*text).to_string(),
            start: ms(*start_ms),
            end: ms(*end_ms),
            confidence_bps: Some(9_800),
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
            duration: w.end.checked_sub(w.start).expect("duration"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D {
                x: 200.0,
                y: 120.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        })
        .collect();

    let total_dur = transcript_doc.duration().checked_add(ms(1_000)).expect("dur");
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Timed Captions".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 400,
                    height: 160,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: total_dur,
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

    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

#[test]
fn eval_resolves_active_words_exact_progress_and_scale_curves_deterministically() {
    let tmp = TempDir::new().expect("tempdir");
    // Two phrases separated by an 800ms pause (> max_gap_ticks = 500ms) and a 60ms short gap inside phrase 1.
    let (dir, mut project) = build_timed_caption_project(
        &tmp,
        "es",
        &[
            ("¡Diseño", 0, 400),
            ("rápido", 460, 860),
            ("español!", 860, 1260),
            ("¿Quién?", 2100, 2600),
            ("áéíóúñ¿¡", 2600, 3200),
        ],
    );

    // Without caption style attached, eval preserves unstyled EvaluatedLayer::Text behavior.
    let unstyled = eval(&project, "comp-main", ms(200)).expect("eval unstyled");
    assert!(matches!(
        unstyled.layers.first(),
        Some(EvaluatedLayer::Text(t)) if t.text == "¡Diseño" && t.language == "es"
    ));

    // Attach Pop caption style onto track-captions via Project.ext["zonda.caption_styles"].
    let style = sample_caption_style(CaptionAnimationMode::Pop);
    let mut tracks = BTreeMap::new();
    let mut comp_tracks = BTreeMap::new();
    comp_tracks.insert(
        "track-captions".to_string(),
        CaptionTrackStyle {
            track_style: Some(AppliedCaptionStyleRef {
                preset_id: Some("pop".to_string()),
                plugin_id: Some("zonda.builtin.caption-styles".to_string()),
                style: style.clone(),
            }),
            clip_styles: BTreeMap::new(),
        },
    );
    tracks.insert("comp-main".to_string(), comp_tracks);
    let ext_payload = AppliedCaptionStylesExt {
        schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
        tracks,
    };
    write_caption_styles_ext(&mut project, &ext_payload).expect("write caption styles ext");

    // Deterministic persistence round-trip: save -> load -> re-serialize byte-identically.
    save_project_dir(&dir, &project).expect("save styled project");
    let (_, reloaded) = load_project_dir(&dir).expect("reload styled project");
    assert_eq!(
        project.to_json_pretty().expect("pretty 1"),
        reloaded.to_json_pretty().expect("pretty 2")
    );
    assert_eq!(
        read_caption_styles_ext(&reloaded).expect("read ext"),
        Some(ext_payload)
    );

    // At t = 100ms (25% into "¡Diseño" [0, 400ms)): exact peak of scale_curve!
    let f_peak = eval(&reloaded, "comp-main", ms(100)).expect("eval at 100ms");
    let Some(EvaluatedLayer::Caption(cap_peak)) = f_peak.layers.first() else {
        panic!("expected EvaluatedLayer::Caption, got {:?}", f_peak.layers);
    };
    assert_eq!(cap_peak.full_text, "¡Diseño rápido español!");
    assert_eq!(cap_peak.language, "es");
    assert_eq!(cap_peak.active_clip_id.as_deref(), Some("cap-0"));
    assert_eq!(cap_peak.active_word_index, Some(0));
    assert_eq!(cap_peak.words.len(), 3);
    assert_eq!(cap_peak.words[0].state, CaptionWordState::Active);
    assert_eq!(cap_peak.words[0].elapsed_ticks, ms(100));
    assert_eq!(cap_peak.words[0].progress_bps, 2_500);
    assert!((cap_peak.words[0].scale - 1.30).abs() < 1e-5);
    assert_eq!(cap_peak.words[0].byte_start, 0);
    assert_eq!(
        &cap_peak.full_text[cap_peak.words[0].byte_start..cap_peak.words[0].byte_end],
        "¡Diseño"
    );
    assert_eq!(cap_peak.words[1].state, CaptionWordState::Upcoming);
    assert_eq!(cap_peak.words[1].progress_bps, 0);
    assert!((cap_peak.words[1].scale - 1.0).abs() < 1e-5);
    assert_eq!(
        &cap_peak.full_text[cap_peak.words[2].byte_start..cap_peak.words[2].byte_end],
        "español!"
    );

    // At t = 430ms (short 60ms inter-word gap <= 500ms): phrase remains visible with word 0 Spoken.
    let f_gap = eval(&reloaded, "comp-main", ms(430)).expect("eval in short gap");
    let Some(EvaluatedLayer::Caption(cap_gap)) = f_gap.layers.first() else {
        panic!("expected phrase to remain visible in short inter-word gap");
    };
    assert_eq!(cap_gap.active_word_index, None);
    assert_eq!(cap_gap.words[0].state, CaptionWordState::Spoken);
    assert_eq!(cap_gap.words[1].state, CaptionWordState::Upcoming);

    // At t = 1600ms (inside 840ms pause > 500ms max_gap_ticks): caption is hidden.
    let f_silence = eval(&reloaded, "comp-main", ms(1600)).expect("eval in silence");
    assert!(
        f_silence.layers.is_empty(),
        "caption must be hidden during silence gap exceeding max_gap_ticks"
    );

    // At t = 2900ms (50% into "áéíóúñ¿¡" [2600, 3200ms) in phrase 2):
    let f_p2 = eval(&reloaded, "comp-main", ms(2900)).expect("eval phrase 2");
    let Some(EvaluatedLayer::Caption(cap_p2)) = f_p2.layers.first() else {
        panic!("expected phrase 2 caption");
    };
    assert_eq!(cap_p2.full_text, "¿Quién? áéíóúñ¿¡");
    assert_eq!(cap_p2.active_clip_id.as_deref(), Some("cap-4"));
    assert_eq!(cap_p2.active_word_index, Some(1));
    assert_eq!(cap_p2.words[0].state, CaptionWordState::Spoken);
    assert_eq!(cap_p2.words[1].state, CaptionWordState::Active);
    assert_eq!(cap_p2.words[1].progress_bps, 5_000);
    assert_eq!(
        &cap_p2.full_text[cap_p2.words[1].byte_start..cap_p2.words[1].byte_end],
        "áéíóúñ¿¡"
    );
}

#[test]
fn eval_exact_tick_boundaries_and_clip_override_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) =
        build_timed_caption_project(&tmp, "en", &[("One", 0, 500), ("Two", 500, 1000)]);

    // Style ONLY clip "cap-1" via per-clip override (leaving "cap-0" unstyled).
    let mut clip_styles = BTreeMap::new();
    clip_styles.insert(
        "cap-1".to_string(),
        AppliedCaptionStyleRef {
            preset_id: Some("karaoke".to_string()),
            plugin_id: None,
            style: sample_caption_style(CaptionAnimationMode::Karaoke),
        },
    );
    let mut comp_tracks = BTreeMap::new();
    comp_tracks.insert(
        "track-captions".to_string(),
        CaptionTrackStyle {
            track_style: None,
            clip_styles,
        },
    );
    let mut tracks = BTreeMap::new();
    tracks.insert("comp-main".to_string(), comp_tracks);
    project.ext.insert(
        CAPTION_STYLE_EXT_NAMESPACE.to_string(),
        serde_json::to_value(&AppliedCaptionStylesExt {
            schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            tracks,
        })
        .expect("serialize ext"),
    );

    // Exact tick before boundary (`500ms - 1 tick`): still in unstyled clip "cap-0".
    let before_boundary = ms(500).checked_sub(Ticks::new(1)).expect("sub 1 tick");
    let f0 = eval(&project, "comp-main", before_boundary).expect("eval before boundary");
    assert!(matches!(
        f0.layers.first(),
        Some(EvaluatedLayer::Text(t)) if t.layer_id == "cap-0" && t.text == "One"
    ));

    // Exact boundary tick (`500ms`): switches deterministically to styled clip "cap-1" at progress_bps = 0.
    let f1 = eval(&project, "comp-main", ms(500)).expect("eval at boundary");
    let Some(EvaluatedLayer::Caption(cap1)) = f1.layers.first() else {
        panic!("expected styled caption at exact 500ms boundary");
    };
    assert_eq!(cap1.active_clip_id.as_deref(), Some("cap-1"));
    assert_eq!(cap1.words.len(), 1);
    assert_eq!(cap1.words[0].elapsed_ticks, Ticks::ZERO);
    assert_eq!(cap1.words[0].progress_bps, 0);

    // Verify exact integer basis-point arithmetic at 1/3 of a second.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let one_third = Ticks::new(one_sec.as_i64() / 3);
    assert_eq!(progress_bps_from_ticks(one_third, one_sec), 3_333);
}

#[test]
fn project_validation_rejects_malformed_or_out_of_bounds_caption_styles_ext() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) = build_timed_caption_project(&tmp, "en", &[("Hello", 0, 500)]);

    // 1. Wrong schema_version rejected.
    project.ext.insert(
        CAPTION_STYLE_EXT_NAMESPACE.to_string(),
        serde_json::json!({ "schema_version": 99, "tracks": {} }),
    );
    assert!(project.validate().is_err());

    // 2. Out-of-bounds scale (> 4.0) rejected.
    let mut bad_style = sample_caption_style(CaptionAnimationMode::Pop);
    bad_style.scale_curve.peak_scale = 9.0;
    let mut comp_tracks = BTreeMap::new();
    comp_tracks.insert(
        "track-captions".to_string(),
        CaptionTrackStyle {
            track_style: Some(AppliedCaptionStyleRef {
                preset_id: Some("pop".to_string()),
                plugin_id: None,
                style: bad_style,
            }),
            clip_styles: BTreeMap::new(),
        },
    );
    let mut tracks = BTreeMap::new();
    tracks.insert("comp-main".to_string(), comp_tracks);
    project.ext.insert(
        CAPTION_STYLE_EXT_NAMESPACE.to_string(),
        serde_json::to_value(&AppliedCaptionStylesExt {
            schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
            tracks,
        })
        .expect("serialize"),
    );
    assert!(project.validate().is_err());
}
