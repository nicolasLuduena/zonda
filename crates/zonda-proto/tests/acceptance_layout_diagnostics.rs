//! Frozen acceptance tests for Issue #143 (`zonda-proto` layout diagnostics schema & engine):
//! - Pure, deterministic `LayoutDiagnostic` & `LayoutDiagnosticReport` schema (no `parley`/`wgpu`).
//! - `TextOverflow`, `OutOfBounds`, `SafeZoneViolation`, and `TextShapeCollision` detection via
//!   injected text-measurement callback.
//! - Clearing/shrinking overflowing text clears `TextOverflow`; hidden/zero-opacity layers excluded.
//! - Bounded diagnostics list (`MAX_LAYOUT_DIAGNOSTICS`, `truncated`, `total_count`).
//! - Adversarial validation (NaN/Inf/zero-scale transforms, bad measurements, invalid configs,
//!   unknown JSON fields) and `zonda-doc` Core layer firewall (zero marketing/platform nouns).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use zonda_doc::{
    ColorRgba, EvaluatedAudioLayer, EvaluatedCaptionLayer, EvaluatedFrame, EvaluatedImageLayer,
    EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, EvaluatedVideoLayer, MediaStorage,
    TextAlignment, TextStyle, Transform2D,
};
use zonda_proto::{
    CanvasEdge, DEFAULT_COLLISION_OVERLAP_RATIO, DEFAULT_TEXT_SAFE_MARGIN_RATIO, LayoutDiagnostic,
    LayoutDiagnosticReport, LayoutDiagnosticsConfig, MAX_LAYOUT_DIAGNOSTICS, NormalizedZoneRect,
    ProtoError, SafeZoneBounds, SafeZoneKind, evaluate_frame_layout_diagnostics,
    evaluate_scene_layout_diagnostics,
};
use zonda_time::{Rational, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-proto sits two levels below repo root")
        .to_path_buf()
}

fn default_text_style(font_size: f32, max_width: Option<f32>) -> TextStyle {
    TextStyle {
        font_family: "Liberation Sans".to_string(),
        font_size,
        font_weight: 700,
        color: ColorRgba::from_u8(255, 255, 255, 255),
        alignment: TextAlignment::Center,
        max_width,
    }
}

fn make_text_layer(
    id: &str,
    text: &str,
    x: f32,
    y: f32,
    max_width: Option<f32>,
) -> EvaluatedLayer {
    EvaluatedLayer::Text(EvaluatedTextLayer {
        layer_id: id.to_string(),
        text: text.to_string(),
        language: "en".to_string(),
        style: default_text_style(24.0, max_width),
        transform: Transform2D {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        opacity: 1.0,
    })
}

fn make_image_layer(id: &str, w: u32, h: u32, x: f32, y: f32) -> EvaluatedLayer {
    EvaluatedLayer::Image(EvaluatedImageLayer {
        layer_id: id.to_string(),
        media_id: format!("media-{id}"),
        asset_path: format!("assets/{id}.png"),
        source_width: w,
        source_height: h,
        transform: Transform2D {
            x,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        opacity: 1.0,
    })
}

fn make_scene(width: u32, height: u32, layers: Vec<EvaluatedLayer>) -> EvaluatedScene {
    EvaluatedScene {
        time_ticks: 0,
        composition_id: "comp-diag".to_string(),
        page_id: "page-1".to_string(),
        canvas_width: width,
        canvas_height: height,
        output_width: width,
        output_height: height,
        background: ColorRgba::from_u8(15, 20, 30, 255),
        layers,
    }
}

#[test]
fn layout_diagnostic_schema_roundtrip_and_strict_validation() {
    assert_eq!(MAX_LAYOUT_DIAGNOSTICS, 64);
    assert!((DEFAULT_TEXT_SAFE_MARGIN_RATIO - 0.05).abs() < 1e-6);
    assert!((DEFAULT_COLLISION_OVERLAP_RATIO - 0.25).abs() < 1e-6);

    let safe_zones = SafeZoneBounds::standard_90_80();
    safe_zones.validate().expect("standard 90/80 safe zones valid");
    assert!((safe_zones.action_safe.x - 0.05).abs() < 1e-6);
    assert!((safe_zones.action_safe.width - 0.90).abs() < 1e-6);
    assert!((safe_zones.title_safe.x - 0.10).abs() < 1e-6);
    assert!((safe_zones.title_safe.width - 0.80).abs() < 1e-6);

    let diagnostics = vec![
        LayoutDiagnostic::TextOverflow {
            layer_id: "layer-title".to_string(),
            overflow_x_px: 42.5,
            overflow_y_px: 12.0,
        },
        LayoutDiagnostic::OutOfBounds {
            layer_id: "layer-logo".to_string(),
            edge: CanvasEdge::Right,
            overshoot_px: 18.0,
        },
        LayoutDiagnostic::SafeZoneViolation {
            layer_id: "layer-caption".to_string(),
            zone_kind: SafeZoneKind::TitleSafe,
            overlap_px: 24.0,
        },
        LayoutDiagnostic::TextShapeCollision {
            layer_id: "layer-title".to_string(),
            other_layer_id: "layer-sub".to_string(),
            overlap_area_px: 1_200.0,
            overlap_ratio: 0.5,
        },
    ];

    assert_eq!(diagnostics[0].layer_id(), "layer-title");
    assert_eq!(diagnostics[1].layer_id(), "layer-logo");
    assert_eq!(diagnostics[2].layer_id(), "layer-caption");
    assert_eq!(diagnostics[3].layer_id(), "layer-title");

    for diag in &diagnostics {
        diag.validate().expect("valid diagnostic");
        let val = serde_json::to_value(diag).expect("serialize diagnostic");
        let decoded: LayoutDiagnostic =
            serde_json::from_value(val.clone()).expect("deserialize diagnostic");
        assert_eq!(&decoded, diag);

        // Must deny unknown fields on every tagged variant.
        let mut bad = val.as_object().cloned().expect("object");
        bad.insert("unexpected_extra".to_string(), json!(1));
        assert!(
            serde_json::from_value::<LayoutDiagnostic>(Value::Object(bad)).is_err(),
            "LayoutDiagnostic must deny unknown fields"
        );
    }

    // Verify canonical snake_case tags.
    assert_eq!(
        serde_json::to_value(&diagnostics[0]).expect("ser")["kind"],
        "text_overflow"
    );
    assert_eq!(
        serde_json::to_value(&diagnostics[1]).expect("ser")["kind"],
        "out_of_bounds"
    );
    assert_eq!(
        serde_json::to_value(&diagnostics[1]).expect("ser")["edge"],
        "right"
    );
    assert_eq!(
        serde_json::to_value(&diagnostics[2]).expect("ser")["kind"],
        "safe_zone_violation"
    );
    assert_eq!(
        serde_json::to_value(&diagnostics[2]).expect("ser")["zone_kind"],
        "title_safe"
    );
    assert_eq!(
        serde_json::to_value(&diagnostics[3]).expect("ser")["kind"],
        "text_shape_collision"
    );

    let report = LayoutDiagnosticReport {
        canvas_width: 1080,
        canvas_height: 1080,
        diagnostics: diagnostics.clone(),
        truncated: false,
        total_count: diagnostics.len(),
    };
    report.validate().expect("valid report");
    assert!(report.has_errors());

    let report_json = serde_json::to_value(&report).expect("serialize report");
    let report_rt: LayoutDiagnosticReport =
        serde_json::from_value(report_json.clone()).expect("deserialize report");
    assert_eq!(report_rt, report);

    let mut bad_report_obj = report_json.as_object().cloned().expect("object");
    bad_report_obj.insert("extra".to_string(), json!(true));
    assert!(serde_json::from_value::<LayoutDiagnosticReport>(Value::Object(bad_report_obj)).is_err());

    // Adversarial validation rejections.
    let invalid_diags = vec![
        LayoutDiagnostic::TextOverflow {
            layer_id: "../escape".to_string(),
            overflow_x_px: 10.0,
            overflow_y_px: 0.0,
        },
        LayoutDiagnostic::TextOverflow {
            layer_id: "layer-a".to_string(),
            overflow_x_px: f32::NAN,
            overflow_y_px: 0.0,
        },
        LayoutDiagnostic::TextOverflow {
            layer_id: "layer-a".to_string(),
            overflow_x_px: -5.0,
            overflow_y_px: 0.0,
        },
        LayoutDiagnostic::TextOverflow {
            layer_id: "layer-a".to_string(),
            overflow_x_px: 0.0,
            overflow_y_px: 0.0,
        },
        LayoutDiagnostic::OutOfBounds {
            layer_id: "layer-a".to_string(),
            edge: CanvasEdge::Left,
            overshoot_px: 0.0,
        },
        LayoutDiagnostic::OutOfBounds {
            layer_id: "layer-a".to_string(),
            edge: CanvasEdge::Top,
            overshoot_px: f32::INFINITY,
        },
        LayoutDiagnostic::SafeZoneViolation {
            layer_id: "layer-a".to_string(),
            zone_kind: SafeZoneKind::ActionSafe,
            overlap_px: -1.0,
        },
        LayoutDiagnostic::TextShapeCollision {
            layer_id: "layer-a".to_string(),
            other_layer_id: "layer-a".to_string(),
            overlap_area_px: 100.0,
            overlap_ratio: 0.5,
        },
        LayoutDiagnostic::TextShapeCollision {
            layer_id: "layer-a".to_string(),
            other_layer_id: "layer-b".to_string(),
            overlap_area_px: 100.0,
            overlap_ratio: 1.5,
        },
    ];
    for bad in invalid_diags {
        assert!(
            matches!(bad.validate(), Err(ProtoError::InvalidField { .. })),
            "expected InvalidField for {bad:?}"
        );
    }

    let bad_zone = NormalizedZoneRect {
        x: 0.5,
        y: 0.1,
        width: 0.8,
        height: 0.5,
    };
    assert!(matches!(
        bad_zone.validate(),
        Err(ProtoError::InvalidField { .. })
    ));

    let inconsistent_report = LayoutDiagnosticReport {
        canvas_width: 1080,
        canvas_height: 1080,
        diagnostics: vec![diagnostics[0].clone()],
        truncated: false,
        total_count: 5,
    };
    assert!(matches!(
        inconsistent_report.validate(),
        Err(ProtoError::InvalidField { .. })
    ));
}

#[test]
fn text_overflow_detects_declared_box_and_safe_margin_overflow_and_clears_when_shrunk_or_emptied() {
    let config = LayoutDiagnosticsConfig::default();

    // 1. Declared `max_width` exceeded horizontally (unbreakable word measured at 210px > 120px).
    let scene_box_overflow = make_scene(
        800,
        600,
        vec![make_text_layer(
            "layer-headline",
            "SUPERLONGUNBREAKABLETOKEN",
            400.0,
            300.0,
            Some(120.0),
        )],
    );
    let report = evaluate_scene_layout_diagnostics(&scene_box_overflow, &config, |text, _, _| {
        if text.len() > 15 {
            Ok([210.0, 32.0])
        } else {
            Ok([90.0, 32.0])
        }
    })
    .expect("evaluate box overflow");

    let overflow = report
        .diagnostics
        .iter()
        .find(|d| matches!(d, LayoutDiagnostic::TextOverflow { layer_id, .. } if layer_id == "layer-headline"))
        .unwrap_or_else(|| panic!("expected TextOverflow, got: {:?}", report.diagnostics));
    match overflow {
        LayoutDiagnostic::TextOverflow {
            overflow_x_px,
            overflow_y_px,
            ..
        } => {
            assert!(
                (*overflow_x_px - 90.0).abs() <= 0.5,
                "expected ~90px horizontal box overflow (210 - 120), got {overflow_x_px}"
            );
            assert!(*overflow_y_px <= 0.5, "expected 0 vertical overflow, got {overflow_y_px}");
        }
        other => panic!("expected TextOverflow, got {other:?}"),
    }

    // 2. Vertical safe-margin overflow (canvas 400x300, 5% safe margin = 15px top/bottom -> safe height 270px).
    //    Text centered at y = 150 with measured height = 300 spans [0, 300], overflowing 15px top + 15px bottom = 30px!
    let scene_tall = make_scene(
        400,
        300,
        vec![make_text_layer(
            "layer-tall",
            "Very tall multi-line paragraph",
            200.0,
            150.0,
            Some(200.0),
        )],
    );
    let tall_report =
        evaluate_scene_layout_diagnostics(&scene_tall, &config, |_, _, _| Ok([200.0, 300.0]))
            .expect("evaluate tall text");
    let tall_overflow = tall_report
        .diagnostics
        .iter()
        .find(|d| matches!(d, LayoutDiagnostic::TextOverflow { layer_id, .. } if layer_id == "layer-tall"))
        .unwrap_or_else(|| panic!("expected vertical TextOverflow, got: {:?}", tall_report.diagnostics));
    match tall_overflow {
        LayoutDiagnostic::TextOverflow {
            overflow_x_px,
            overflow_y_px,
            ..
        } => {
            assert!(*overflow_x_px <= 0.5);
            assert!(
                (*overflow_y_px - 30.0).abs() <= 0.5,
                "expected ~30px vertical safe-margin overflow, got {overflow_y_px}"
            );
        }
        other => panic!("expected TextOverflow, got {other:?}"),
    }

    // 3. Shrinking the text clears `TextOverflow`.
    let scene_shrunk = make_scene(
        800,
        600,
        vec![make_text_layer(
            "layer-headline",
            "Short",
            400.0,
            300.0,
            Some(120.0),
        )],
    );
    let shrunk_report =
        evaluate_scene_layout_diagnostics(&scene_shrunk, &config, |_, _, _| Ok([120.0, 28.0]))
            .expect("evaluate shrunk text");
    assert!(
        shrunk_report.diagnostics.is_empty(),
        "shrunk text fitting inside box and safe margins must emit zero diagnostics, got: {:?}",
        shrunk_report.diagnostics
    );
    assert!(!shrunk_report.has_errors());

    // 4. Clearing text to empty or whitespace clears `TextOverflow` completely.
    for empty_text in ["", "   \n\t  "] {
        let scene_empty = make_scene(
            400,
            300,
            vec![make_text_layer(
                "layer-headline",
                empty_text,
                200.0,
                150.0,
                Some(390.0),
            )],
        );
        let empty_report =
            evaluate_scene_layout_diagnostics(&scene_empty, &config, |_, _, _| Ok([390.0, 40.0]))
                .expect("evaluate empty text");
        assert!(
            empty_report.diagnostics.is_empty(),
            "empty/whitespace text `{empty_text:?}` must emit zero diagnostics, got: {:?}",
            empty_report.diagnostics
        );
    }

    // 5. Zero-opacity text layers are invisible and emit zero diagnostics.
    let mut invisible_text = make_text_layer("layer-invisible", "Huge", 200.0, 150.0, Some(100.0));
    if let EvaluatedLayer::Text(ref mut t) = invisible_text {
        t.opacity = 0.0;
    }
    let invis_report = evaluate_scene_layout_diagnostics(
        &make_scene(400, 300, vec![invisible_text]),
        &config,
        |_, _, _| Ok([500.0, 400.0]),
    )
    .expect("evaluate zero-opacity layer");
    assert!(invis_report.diagnostics.is_empty());
}

#[test]
fn out_of_bounds_safe_zone_violation_and_text_collision_are_deterministic() {
    let config = LayoutDiagnosticsConfig {
        safe_zones: Some(SafeZoneBounds::standard_90_80()),
        ..LayoutDiagnosticsConfig::default()
    };

    // Canvas 1000x1000:
    // - action_safe = [50, 50, 950, 950]
    // - title_safe  = [100, 100, 900, 900]
    // Layers:
    // 1. `layer-bg`: full-bleed background 1000x1000 centered at (500, 500) -> MUST NOT trigger SafeZoneViolation or OutOfBounds.
    // 2. `layer-oob-img`: 200x100 centered at (40, 20) -> min_x = -60 (Left overshoot 60px), min_y = -30 (Top overshoot 30px), and crosses action_safe!
    // 3. `layer-edge-text`: measured 200x40 centered at (160, 200) -> x in [60, 260]: inside canvas [0, 1000],
    //    inside 5% safe text margin [50, 950], BUT crosses title_safe left edge (100) by 40px!
    // 4. `layer-collide-a` & `layer-collide-b`: two text layers overlapping heavily at (500, 500).
    // 5. `layer-clean-text`: well-separated text at (500, 750) -> zero collision.
    let scene = make_scene(
        1000,
        1000,
        vec![
            make_image_layer("layer-bg", 1000, 1000, 500.0, 500.0),
            make_image_layer("layer-oob-img", 200, 100, 40.0, 20.0),
            make_text_layer("layer-edge-text", "Near Edge", 160.0, 200.0, Some(200.0)),
            make_text_layer("layer-collide-a", "Title A", 500.0, 500.0, Some(200.0)),
            make_text_layer("layer-collide-b", "Title B", 520.0, 510.0, Some(200.0)),
            make_text_layer("layer-clean-text", "Footer", 500.0, 750.0, Some(200.0)),
        ],
    );

    let measure = |text: &str, _: &str, _: &TextStyle| -> Result<[f32; 2], ProtoError> {
        match text {
            "Near Edge" => Ok([200.0, 40.0]),
            "Title A" | "Title B" => Ok([200.0, 60.0]),
            _ => Ok([160.0, 36.0]),
        }
    };

    let report1 = evaluate_scene_layout_diagnostics(&scene, &config, measure)
        .expect("evaluate scene diagnostics #1");
    let report2 = evaluate_scene_layout_diagnostics(&scene, &config, measure)
        .expect("evaluate scene diagnostics #2");
    assert_eq!(report1, report2, "layout diagnostics must be strictly deterministic");
    report1.validate().expect("report valid");

    // Full-bleed background must NOT produce SafeZoneViolation or OutOfBounds.
    assert!(
        !report1
            .diagnostics
            .iter()
            .any(|d| d.layer_id() == "layer-bg"),
        "full-bleed background must not trigger diagnostics: {:?}",
        report1.diagnostics
    );

    // OutOfBounds on Left (60px) and Top (30px) for `layer-oob-img`.
    assert!(
        report1.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds {
                layer_id,
                edge: CanvasEdge::Left,
                overshoot_px,
            } if layer_id == "layer-oob-img" && (*overshoot_px - 60.0).abs() <= 0.5
        )),
        "expected Left OutOfBounds (~60px) for layer-oob-img: {:?}",
        report1.diagnostics
    );
    assert!(
        report1.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds {
                layer_id,
                edge: CanvasEdge::Top,
                overshoot_px,
            } if layer_id == "layer-oob-img" && (*overshoot_px - 30.0).abs() <= 0.5
        )),
        "expected Top OutOfBounds (~30px) for layer-oob-img: {:?}",
        report1.diagnostics
    );

    // ActionSafe violation for foreground `layer-oob-img`.
    assert!(
        report1.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::SafeZoneViolation {
                layer_id,
                zone_kind: SafeZoneKind::ActionSafe,
                overlap_px,
            } if layer_id == "layer-oob-img" && *overlap_px > 100.0
        )),
        "expected ActionSafe SafeZoneViolation for layer-oob-img: {:?}",
        report1.diagnostics
    );

    // TitleSafe violation (~40px) for `layer-edge-text`.
    assert!(
        report1.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::SafeZoneViolation {
                layer_id,
                zone_kind: SafeZoneKind::TitleSafe,
                overlap_px,
            } if layer_id == "layer-edge-text" && (*overlap_px - 40.0).abs() <= 0.5
        )),
        "expected TitleSafe SafeZoneViolation (~40px) for layer-edge-text: {:?}",
        report1.diagnostics
    );

    // TextShapeCollision between `layer-collide-a` and `layer-collide-b` (overlap = 180 * 50 = 9000 / 12000 = 0.75).
    assert!(
        report1.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextShapeCollision {
                layer_id,
                other_layer_id,
                overlap_area_px,
                overlap_ratio,
            } if layer_id == "layer-collide-a"
                && other_layer_id == "layer-collide-b"
                && (*overlap_area_px - 9_000.0).abs() <= 1.0
                && (*overlap_ratio - 0.75).abs() <= 0.02
        )),
        "expected TextShapeCollision between layer-collide-a and layer-collide-b: {:?}",
        report1.diagnostics
    );

    // `layer-clean-text` must have zero diagnostics.
    assert!(
        !report1
            .diagnostics
            .iter()
            .any(|d| d.layer_id() == "layer-clean-text"),
        "clean well-spaced text layer must emit zero diagnostics: {:?}",
        report1.diagnostics
    );

    // Timed EvaluatedFrame (Video + Caption + Audio) works via `evaluate_frame_layout_diagnostics`.
    let timed_frame = EvaluatedFrame {
        time: Ticks::from_seconds(1).expect("1s"),
        composition_id: "comp-timed".to_string(),
        page_id: None,
        canvas_width: 1080,
        canvas_height: 1920,
        output_width: 1080,
        output_height: 1920,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![
            EvaluatedLayer::Video(EvaluatedVideoLayer {
                track_id: "track-v1".to_string(),
                clip_id: "clip-oob".to_string(),
                media_id: "media-v1".to_string(),
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/v1.mp4".to_string(),
                source_time: Ticks::ZERO,
                source_width: 400,
                source_height: 300,
                transform: Transform2D {
                    x: 1000.0,
                    y: 960.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
            EvaluatedLayer::Caption(EvaluatedCaptionLayer {
                track_id: "track-cap".to_string(),
                active_clip_id: Some("clip-cap-1".to_string()),
                active_word_index: None,
                full_text: "Caption crossing bottom title safe".to_string(),
                language: "en".to_string(),
                mode: zonda_doc::CaptionAnimationMode::Karaoke,
                font_family: "Liberation Sans".to_string(),
                font_size: 48.0,
                alignment: TextAlignment::Center,
                max_width: Some(800.0),
                base_color: ColorRgba::from_u8(255, 255, 255, 255),
                active_color: ColorRgba::from_u8(255, 220, 0, 255),
                spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
                background_pill: None,
                outline: None,
                shadow: None,
                words: Vec::new(),
                transform: Transform2D {
                    x: 540.0,
                    y: 1850.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
                opacity: 1.0,
            }),
            EvaluatedLayer::Audio(EvaluatedAudioLayer {
                track_id: "track-a1".to_string(),
                clip_id: "clip-a1".to_string(),
                media_id: "media-a1".to_string(),
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/a1.wav".to_string(),
                source_time: Ticks::ZERO,
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_seconds(2).expect("2s"),
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                effective_gain: 1.0,
            }),
        ],
    };

    let timed_report =
        evaluate_frame_layout_diagnostics(&timed_frame, &config, |_, _, _| Ok([600.0, 80.0]))
            .expect("evaluate timed frame");
    assert!(
        timed_report.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds {
                layer_id,
                edge: CanvasEdge::Right,
                overshoot_px,
            } if layer_id == "clip-oob" && (*overshoot_px - 120.0).abs() <= 0.5
        )),
        "expected Right OutOfBounds for timed video clip-oob: {:?}",
        timed_report.diagnostics
    );
    assert!(
        timed_report.diagnostics.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::SafeZoneViolation {
                layer_id,
                zone_kind: SafeZoneKind::TitleSafe,
                ..
            } if layer_id == "clip-cap-1"
        )),
        "expected TitleSafe violation for timed caption clip-cap-1: {:?}",
        timed_report.diagnostics
    );
    assert!(
        !timed_report
            .diagnostics
            .iter()
            .any(|d| d.layer_id() == "clip-a1"),
        "audio clips must never emit spatial layout diagnostics"
    );
}

#[test]
fn adversarial_invalid_transforms_nonfinite_measurements_and_bounded_truncation() {
    let config = LayoutDiagnosticsConfig::default();

    // 1. NaN / Inf / zero-scale layer transforms fail cleanly with ProtoError::InvalidField.
    for bad_transform in [
        Transform2D {
            x: f32::NAN,
            y: 100.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        Transform2D {
            x: 100.0,
            y: f32::INFINITY,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        Transform2D {
            x: 100.0,
            y: 100.0,
            scale_x: 0.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        Transform2D {
            x: 100.0,
            y: 100.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: f32::NEG_INFINITY,
        },
    ] {
        let mut layer = make_text_layer("layer-bad", "Hello", 100.0, 100.0, Some(100.0));
        if let EvaluatedLayer::Text(ref mut t) = layer {
            t.transform = bad_transform;
        }
        let err = evaluate_scene_layout_diagnostics(
            &make_scene(400, 300, vec![layer]),
            &config,
            |_, _, _| Ok([80.0, 24.0]),
        )
        .expect_err("invalid transform must error cleanly");
        assert!(matches!(err, ProtoError::InvalidField { .. }));
    }

    // 2. Non-finite or non-positive text measurement fails cleanly.
    let simple_scene = make_scene(
        400,
        300,
        vec![make_text_layer("layer-t", "Hello", 200.0, 150.0, None)],
    );
    for bad_measure in [[f32::NAN, 20.0], [20.0, f32::INFINITY], [0.0, 20.0], [-5.0, 20.0]] {
        let err =
            evaluate_scene_layout_diagnostics(&simple_scene, &config, |_, _, _| Ok(bad_measure))
                .expect_err("non-finite/non-positive measurement must error");
        assert!(matches!(err, ProtoError::InvalidField { .. }));
    }

    // 3. Invalid config values rejected cleanly.
    for bad_cfg in [
        LayoutDiagnosticsConfig {
            text_safe_margin_ratio: -0.1,
            ..LayoutDiagnosticsConfig::default()
        },
        LayoutDiagnosticsConfig {
            text_safe_margin_ratio: 0.5,
            ..LayoutDiagnosticsConfig::default()
        },
        LayoutDiagnosticsConfig {
            collision_overlap_ratio: f32::NAN,
            ..LayoutDiagnosticsConfig::default()
        },
        LayoutDiagnosticsConfig {
            max_diagnostics: 0,
            ..LayoutDiagnosticsConfig::default()
        },
        LayoutDiagnosticsConfig {
            max_diagnostics: MAX_LAYOUT_DIAGNOSTICS + 1,
            ..LayoutDiagnosticsConfig::default()
        },
    ] {
        let err = evaluate_scene_layout_diagnostics(&simple_scene, &bad_cfg, |_, _, _| {
            Ok([80.0, 24.0])
        })
        .expect_err("invalid config must error");
        assert!(matches!(err, ProtoError::InvalidField { .. }));
    }

    // 4. Bounded truncation when a scene produces > MAX_LAYOUT_DIAGNOSTICS findings.
    let mut many_layers = Vec::new();
    for i in 0..80 {
        many_layers.push(make_image_layer(
            &format!("layer-oob-{i:03}"),
            100,
            100,
            -20.0,
            -20.0,
        ));
    }
    let huge_scene = make_scene(400, 300, many_layers);
    let bounded =
        evaluate_scene_layout_diagnostics(&huge_scene, &config, |_, _, _| Ok([50.0, 20.0]))
            .expect("evaluate bounded scene");
    bounded.validate().expect("truncated report valid");
    assert_eq!(bounded.diagnostics.len(), MAX_LAYOUT_DIAGNOSTICS);
    assert!(bounded.truncated);
    assert!(
        bounded.total_count > MAX_LAYOUT_DIAGNOSTICS,
        "total_count ({}) must exceed MAX_LAYOUT_DIAGNOSTICS ({})",
        bounded.total_count,
        MAX_LAYOUT_DIAGNOSTICS
    );

    // 5. Layer firewall: `zonda-doc` Core must stay free of platform/marketing nouns and Parley.
    let doc_cargo = fs::read_to_string(repo_root().join("crates").join("zonda-doc").join("Cargo.toml"))
        .expect("read zonda-doc Cargo.toml")
        .to_ascii_lowercase();
    for forbidden in ["parley", "wgpu", "zonda-render", "zonda-plugin", "rune"] {
        assert!(
            !doc_cargo.contains(forbidden),
            "Layer firewall violation: `{forbidden}` found in crates/zonda-doc/Cargo.toml"
        );
    }
    let doc_src = repo_root().join("crates").join("zonda-doc").join("src");
    for entry in fs::read_dir(&doc_src).expect("read zonda-doc/src").flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let body = fs::read_to_string(&path).expect("read zonda-doc rs");
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            for forbidden in ["platform_preset", "title_safe", "action_safe", "parley", "wgpu"] {
                assert!(
                    !lower.contains(forbidden),
                    "Layer firewall violation: `{forbidden}` leaked into {} (`{trimmed}`)",
                    path.display()
                );
            }
        }
    }
}
