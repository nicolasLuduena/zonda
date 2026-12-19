//! Frozen acceptance tests for Issue #114 (`zonda-proto`):
//! - All 22 new AI-native `Command` variants roundtrip deterministically and validate statically.
//! - Unknown JSON fields are rejected (`deny_unknown_fields`), optional fields default on omission.
//! - Exact integer `Ticks`, positive `Rational`, bounded opacity/gain, finite floats, and BCP-47
//!   language tags are enforced.
//! - `zonda_proto::command_json_schema()` is deterministic, documented, complete, and filterable.
//! - New reversible `DiffOp` variants serialize, validate, and reject malformed payloads.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Deliverable, ExportFormat, Layer, LayerKind,
    MAX_AUDIO_GAIN, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D, VariableId,
};
use zonda_proto::{Command, DiffKind, DiffOp, DocumentDiff, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};

fn transform(x: f32, y: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn text_style(font_size: f32) -> TextStyle {
    TextStyle {
        font_family: "sans-serif".to_string(),
        font_size,
        font_weight: 700,
        color: ColorRgba::from_u8(248, 250, 252, 255),
        alignment: TextAlignment::Center,
        max_width: Some(320.0),
    }
}

fn text_layer(id: &str, text: &str, language: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: transform(64.0, 48.0),
        content: LayerKind::Text {
            text: text.to_string(),
            language: language.to_string(),
            style: text_style(36.0),
        },
    }
}

fn image_layer(id: &str, media_id: &str) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 0.9,
        transform: transform(32.0, 24.0),
        content: LayerKind::Image {
            media_id: media_id.to_string(),
        },
    }
}

fn sample_clip(id: &str) -> Clip {
    Clip {
        id: id.to_string(),
        name: format!("Clip {id}"),
        media_id: "media-video".to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::from_seconds(1).expect("1s"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform: transform(64.0, 48.0),
    }
}

fn sample_audio_clip(id: &str) -> AudioClip {
    AudioClip {
        id: id.to_string(),
        name: format!("Audio Clip {id}"),
        media_id: "media-audio".to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::from_seconds(1).expect("1s"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        gain: 1.0,
        muted: false,
    }
}

fn sample_track(id: &str, kind: TrackKind) -> Track {
    Track {
        id: id.to_string(),
        name: format!("Track {id}"),
        kind,
        visible: true,
        clips: Vec::new(),
    }
}

fn sample_audio_track(id: &str) -> AudioTrack {
    AudioTrack {
        id: id.to_string(),
        name: format!("Audio Track {id}"),
        gain: 1.0,
        muted: false,
        clips: Vec::new(),
    }
}

fn sample_timeline(seconds: i64) -> Timeline {
    Timeline {
        width: 640,
        height: 360,
        background: ColorRgba::from_u8(12, 14, 18, 255),
        frame_rate: FrameRate::FPS_30,
        duration: Ticks::from_seconds(seconds).expect("duration"),
        tracks: vec![sample_track("track-v1", TrackKind::Video)],
    }
}

fn sample_deliverable(id: &str) -> Deliverable {
    Deliverable {
        id: id.to_string(),
        name: format!("Deliverable {id}"),
        composition_id: "comp-static".to_string(),
        format: ExportFormat::Png,
        width: 640,
        height: 360,
        copy_docs: Vec::new(),
    }
}

fn variable_id(id: &str) -> VariableId {
    VariableId::new(id).expect("valid variable id")
}

fn all_new_commands() -> Vec<(Command, &'static str)> {
    vec![
        (
            Command::UpdateLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                name: Some("Headline".to_string()),
                opacity: Some(0.75),
                transform: Some(transform(120.0, 80.0)),
                content: Some(LayerKind::Text {
                    text: "Updated headline".to_string(),
                    language: "es-419".to_string(),
                    style: text_style(52.0),
                }),
            },
            "update_layer",
        ),
        (
            Command::RemoveLayer {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
            },
            "remove_layer",
        ),
        (
            Command::RemovePage {
                composition_id: "comp-static".to_string(),
                page_id: "page-2".to_string(),
            },
            "remove_page",
        ),
        (
            Command::SetPageBackground {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                background: ColorRgba::from_u8(20, 30, 40, 255),
            },
            "set_page_background",
        ),
        (
            Command::AddClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip: sample_clip("clip-new"),
            },
            "add_clip",
        ),
        (
            Command::UpdateClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-new".to_string(),
                name: Some("Renamed Clip".to_string()),
                media_id: Some("media-video".to_string()),
                timeline_in: Some(Ticks::new(705_600_000)),
                duration: Some(Ticks::new(705_600_000)),
                source_in: Some(Ticks::ZERO),
                playback_rate: Some(Rational::new(3, 2).expect("3/2")),
                opacity: Some(0.5),
                transform: Some(transform(10.0, 20.0)),
            },
            "update_clip",
        ),
        (
            Command::RemoveClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-new".to_string(),
            },
            "remove_clip",
        ),
        (
            Command::RemoveTrack {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
            },
            "remove_track",
        ),
        (
            Command::ReorderTrack {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                to_index: 1,
            },
            "reorder_track",
        ),
        (
            Command::SetTrackVisibility {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                visible: false,
            },
            "set_track_visibility",
        ),
        (
            Command::UpdateTimeline {
                composition_id: "comp-timed".to_string(),
                duration: Some(Ticks::from_seconds(5).expect("5s")),
                frame_rate: Some(FrameRate::FPS_60),
                background: Some(ColorRgba::from_u8(1, 2, 3, 255)),
            },
            "update_timeline",
        ),
        (
            Command::AddAudioTrack {
                composition_id: "comp-timed".to_string(),
                track: sample_audio_track("audio-2"),
                index: Some(0),
            },
            "add_audio_track",
        ),
        (
            Command::UpdateAudioTrack {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-2".to_string(),
                name: Some("Voice Mix".to_string()),
                gain: Some(1.5),
                muted: Some(true),
            },
            "update_audio_track",
        ),
        (
            Command::RemoveAudioTrack {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-2".to_string(),
            },
            "remove_audio_track",
        ),
        (
            Command::AddAudioClip {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                clip: sample_audio_clip("audio-clip-new"),
            },
            "add_audio_clip",
        ),
        (
            Command::UpdateAudioClip {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                clip_id: "audio-clip-new".to_string(),
                name: Some("Intro VO".to_string()),
                media_id: Some("media-audio".to_string()),
                timeline_in: Some(Ticks::ZERO),
                duration: Some(Ticks::from_millis(500).expect("500ms")),
                source_in: Some(Ticks::ZERO),
                playback_rate: Some(Rational::new(1, 2).expect("1/2")),
                gain: Some(2.0),
                muted: Some(false),
            },
            "update_audio_clip",
        ),
        (
            Command::RemoveAudioClip {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                clip_id: "audio-clip-new".to_string(),
            },
            "remove_audio_clip",
        ),
        (
            Command::SetProjectTitle {
                title: "AI-Native Studio Project".to_string(),
            },
            "set_project_title",
        ),
        (
            Command::UpdateDeliverable {
                deliverable_id: "deliv-main".to_string(),
                name: Some("Final PNG".to_string()),
                composition_id: Some("comp-static".to_string()),
                format: Some(ExportFormat::Webp),
                width: Some(1280),
                height: Some(720),
            },
            "update_deliverable",
        ),
        (
            Command::RemoveDeliverable {
                deliverable_id: "deliv-main".to_string(),
            },
            "remove_deliverable",
        ),
        (
            Command::RemoveComposition {
                composition_id: "comp-timed".to_string(),
            },
            "remove_composition",
        ),
        (
            Command::DeleteVariable {
                variable_id: variable_id("color.primary"),
            },
            "delete_variable",
        ),
    ]
}

#[test]
fn all_new_commands_roundtrip_deterministically_and_validate() {
    let commands = all_new_commands();
    assert_eq!(commands.len(), 22, "expected all 22 new Command variants");

    let mut tags = BTreeSet::new();
    for (cmd, expected_tag) in &commands {
        cmd.validate().unwrap_or_else(|err| {
            panic!("command `{expected_tag}` must validate, got: {err}");
        });
        assert!(
            tags.insert(*expected_tag),
            "duplicate command tag in fixture: {expected_tag}"
        );

        let json = cmd
            .to_json_pretty()
            .unwrap_or_else(|err| panic!("serialize `{expected_tag}`: {err}"));
        assert!(json.ends_with('\n'));
        assert!(!json.ends_with("\n\n"));

        let value: Value = serde_json::from_str(&json).expect("parse serialized command JSON");
        assert_eq!(
            value.get("type").and_then(Value::as_str),
            Some(*expected_tag),
            "serde snake_case tag mismatch for {expected_tag}"
        );

        let decoded = Command::from_json_str(&json)
            .unwrap_or_else(|err| panic!("deserialize `{expected_tag}`: {err}"));
        assert_eq!(&decoded, cmd);
        let json_again = decoded.to_json_pretty().expect("reserialize command");
        assert_eq!(json, json_again, "serialization must be deterministic");
    }

    // Wrap all commands in one Transaction and verify deterministic roundtrip + validation.
    let tx = Transaction::new(
        "All 22 AI-native commands",
        commands.into_iter().map(|(cmd, _)| cmd).collect(),
    )
    .expect("valid transaction containing all new commands");
    let tx_json = tx.to_json_pretty().expect("serialize transaction");
    let tx_roundtrip = Transaction::from_json_str(&tx_json).expect("parse transaction");
    assert_eq!(tx_roundtrip, tx);
    assert_eq!(
        tx_roundtrip
            .to_json_pretty()
            .expect("reserialize transaction"),
        tx_json
    );
}

#[test]
fn optional_command_fields_default_on_omission_and_unknown_fields_are_rejected() {
    let minimal_payloads = [
        json!({
            "type": "update_layer",
            "composition_id": "comp-static",
            "page_id": "page-1",
            "layer_id": "layer-title"
        }),
        json!({
            "type": "update_clip",
            "composition_id": "comp-timed",
            "track_id": "track-v1",
            "clip_id": "clip-a"
        }),
        json!({
            "type": "update_timeline",
            "composition_id": "comp-timed"
        }),
        json!({
            "type": "add_audio_track",
            "composition_id": "comp-timed",
            "track": {
                "id": "audio-2",
                "name": "Audio 2",
                "gain": 1.0,
                "clips": []
            }
        }),
        json!({
            "type": "update_audio_track",
            "composition_id": "comp-timed",
            "track_id": "audio-1"
        }),
        json!({
            "type": "update_audio_clip",
            "composition_id": "comp-timed",
            "track_id": "audio-1",
            "clip_id": "audio-clip-a"
        }),
        json!({
            "type": "update_deliverable",
            "deliverable_id": "deliv-main"
        }),
    ];
    for payload in minimal_payloads {
        let raw = serde_json::to_string(&payload).expect("serialize minimal payload");
        let cmd = Command::from_json_str(&raw)
            .unwrap_or_else(|err| panic!("minimal payload must default optional fields: {err}"));
        cmd.validate().expect("minimal command must validate");
    }

    // Every one of the 22 new commands rejects unknown top-level JSON fields.
    for (cmd, tag) in all_new_commands() {
        let mut value = serde_json::to_value(&cmd).expect("serialize command value");
        let object = value
            .as_object_mut()
            .unwrap_or_else(|| panic!("command `{tag}` must serialize as JSON object"));
        object.insert("unexpected_field".to_string(), json!("nope"));
        let raw = serde_json::to_string(&value).expect("serialize with unknown field");
        assert!(
            Command::from_json_str(&raw).is_err(),
            "unknown field must be rejected for `{tag}`"
        );
    }
}

#[test]
fn new_commands_reject_float_ticks_invalid_ranges_non_finite_floats_and_bad_bcp47() {
    // 1. Exact integer Ticks only: raw floating point timestamps/durations must be rejected.
    let float_payloads = [
        r#"{"type":"add_clip","composition_id":"comp-timed","track_id":"track-v1","clip":{"id":"clip-x","name":"Clip X","media_id":"media-video","timeline_in":1.5,"duration":705600000,"source_in":0,"playback_rate":{"num":1,"den":1},"opacity":1.0,"transform":{"x":0.0,"y":0.0,"scale_x":1.0,"scale_y":1.0,"rotation_deg":0.0}}}"#,
        r#"{"type":"update_clip","composition_id":"comp-timed","track_id":"track-v1","clip_id":"clip-a","duration":2.25}"#,
        r#"{"type":"add_audio_clip","composition_id":"comp-timed","track_id":"audio-1","clip":{"id":"audio-clip-x","name":"Audio Clip X","media_id":"media-audio","timeline_in":0.5,"duration":705600000,"source_in":0,"playback_rate":{"num":1,"den":1},"gain":1.0,"muted":false}}"#,
        r#"{"type":"update_audio_clip","composition_id":"comp-timed","track_id":"audio-1","clip_id":"audio-clip-a","timeline_in":0.5}"#,
        r#"{"type":"update_timeline","composition_id":"comp-timed","duration":1.5}"#,
    ];
    for payload in float_payloads {
        assert!(
            Command::from_json_str(payload).is_err(),
            "float Ticks payload must be rejected: {payload}"
        );
    }

    // 2. Non-positive Rational and invalid FrameRate fail JSON parse or validation.
    for payload in [
        r#"{"type":"update_clip","composition_id":"comp-timed","track_id":"track-v1","clip_id":"clip-a","playback_rate":{"num":0,"den":1}}"#,
        r#"{"type":"update_clip","composition_id":"comp-timed","track_id":"track-v1","clip_id":"clip-a","playback_rate":{"num":-1,"den":2}}"#,
        r#"{"type":"update_clip","composition_id":"comp-timed","track_id":"track-v1","clip_id":"clip-a","playback_rate":{"num":1,"den":0}}"#,
        r#"{"type":"update_audio_clip","composition_id":"comp-timed","track_id":"audio-1","clip_id":"audio-clip-a","playback_rate":{"num":0,"den":1}}"#,
        r#"{"type":"update_audio_clip","composition_id":"comp-timed","track_id":"audio-1","clip_id":"audio-clip-a","playback_rate":{"num":-3,"den":2}}"#,
    ] {
        let rejected = match Command::from_json_str(payload) {
            Ok(cmd) => cmd.validate().is_err(),
            Err(_) => true,
        };
        assert!(
            rejected,
            "non-positive Rational must be rejected: {payload}"
        );
    }

    let mut clip_zero_rate = sample_clip("clip-rate");
    clip_zero_rate.playback_rate = Rational::new(0, 1).expect("zero rational");
    let mut audio_zero_rate = sample_audio_clip("audio-rate");
    audio_zero_rate.playback_rate = Rational::new(-1, 2).expect("negative rational");

    let mut layer_inf_transform = image_layer("layer-inf", "media-image");
    layer_inf_transform.transform.x = f32::INFINITY;

    let mut clip_bad_opacity = sample_clip("clip-opacity");
    clip_bad_opacity.opacity = -0.01;

    let mut clip_nan_opacity = sample_clip("clip-nan");
    clip_nan_opacity.opacity = f32::NAN;

    let mut audio_clip_high_gain = sample_audio_clip("audio-gain");
    audio_clip_high_gain.gain = MAX_AUDIO_GAIN + 0.5;

    let mut audio_clip_nan_gain = sample_audio_clip("audio-nan");
    audio_clip_nan_gain.gain = f32::NAN;

    let mut audio_track_high_gain = sample_audio_track("audio-high");
    audio_track_high_gain.gain = MAX_AUDIO_GAIN + 0.1;

    let mut audio_clip_zero_duration = sample_audio_clip("audio-zero");
    audio_clip_zero_duration.duration = Ticks::ZERO;

    let mut audio_clip_negative_duration = sample_audio_clip("audio-negative");
    audio_clip_negative_duration.duration = Ticks::new(-705_600_000);

    let invalid_commands = vec![
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-opacity".to_string(),
            name: None,
            opacity: Some(1.1),
            transform: None,
            content: None,
        },
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-nan".to_string(),
            name: None,
            opacity: Some(f32::NAN),
            transform: None,
            content: None,
        },
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-inf".to_string(),
            name: None,
            opacity: None,
            transform: Some(layer_inf_transform.transform),
            content: None,
        },
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-bcp47".to_string(),
            name: None,
            opacity: None,
            transform: None,
            content: Some(LayerKind::Text {
                text: "Bad locale".to_string(),
                language: "en_US".to_string(),
                style: text_style(32.0),
            }),
        },
        Command::UpdateLayer {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-bcp47-short".to_string(),
            name: None,
            opacity: None,
            transform: None,
            content: Some(LayerKind::Text {
                text: "Bad locale".to_string(),
                language: "e".to_string(),
                style: text_style(32.0),
            }),
        },
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: {
                let mut c = sample_clip("clip-zero-dur");
                c.duration = Ticks::ZERO;
                c
            },
        },
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: {
                let mut c = sample_clip("clip-neg-dur");
                c.duration = Ticks::new(-1);
                c
            },
        },
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: clip_bad_opacity,
        },
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: clip_nan_opacity,
        },
        Command::AddClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip: clip_zero_rate,
        },
        Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: Some(Ticks::ZERO),
            duration: Some(Ticks::ZERO),
            source_in: None,
            playback_rate: None,
            opacity: None,
            transform: None,
        },
        Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: Some(Ticks::new(-10)),
            source_in: None,
            playback_rate: None,
            opacity: None,
            transform: None,
        },
        Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: Some(Ticks::new(-1)),
            duration: None,
            source_in: None,
            playback_rate: None,
            opacity: Some(f32::INFINITY),
            transform: None,
        },
        Command::UpdateClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: Some(Ticks::new(-1)),
            playback_rate: Some(Rational::new(0, 1).expect("zero")),
            opacity: None,
            transform: None,
        },
        Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: Some(Ticks::ZERO),
            frame_rate: None,
            background: None,
        },
        Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: Some(Ticks::new(-705_600_000)),
            frame_rate: None,
            background: None,
        },
        Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: None,
            frame_rate: Some(FrameRate { num: 0, den: 1 }),
            background: None,
        },
        Command::UpdateTimeline {
            composition_id: "comp-timed".to_string(),
            duration: None,
            frame_rate: None,
            background: Some(ColorRgba {
                r: 1.2,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            }),
        },
        Command::AddAudioTrack {
            composition_id: "comp-timed".to_string(),
            track: audio_track_high_gain,
            index: None,
        },
        Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            name: None,
            gain: Some(MAX_AUDIO_GAIN + 0.01),
            muted: None,
        },
        Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            name: None,
            gain: Some(-0.1),
            muted: None,
        },
        Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            name: None,
            gain: Some(f32::NAN),
            muted: None,
        },
        Command::UpdateAudioTrack {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            name: None,
            gain: Some(f32::INFINITY),
            muted: None,
        },
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: audio_clip_high_gain,
        },
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: audio_clip_nan_gain,
        },
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: audio_clip_zero_duration,
        },
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: audio_clip_negative_duration,
        },
        Command::AddAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip: audio_zero_rate,
        },
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: Some(Ticks::ZERO),
            source_in: None,
            playback_rate: None,
            gain: None,
            muted: None,
        },
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: Some(Ticks::new(-5)),
            source_in: None,
            playback_rate: None,
            gain: None,
            muted: None,
        },
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: Some(Rational::new(0, 1).expect("zero")),
            gain: Some(-1.0),
            muted: None,
        },
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: None,
            gain: Some(MAX_AUDIO_GAIN + 0.1),
            muted: None,
        },
        Command::UpdateAudioClip {
            composition_id: "comp-timed".to_string(),
            track_id: "audio-1".to_string(),
            clip_id: "audio-clip-a".to_string(),
            name: None,
            media_id: None,
            timeline_in: None,
            duration: None,
            source_in: None,
            playback_rate: None,
            gain: Some(f32::NEG_INFINITY),
            muted: None,
        },
        Command::SetProjectTitle {
            title: "   ".to_string(),
        },
        Command::UpdateDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: None,
            composition_id: None,
            format: None,
            width: Some(0),
            height: None,
        },
        Command::UpdateDeliverable {
            deliverable_id: "deliv-main".to_string(),
            name: Some("  ".to_string()),
            composition_id: None,
            format: None,
            width: None,
            height: None,
        },
        Command::RemoveLayer {
            composition_id: "comp-static".to_string(),
            page_id: "../escape".to_string(),
            layer_id: "layer-title".to_string(),
        },
    ];

    assert!(invalid_commands.len() >= 30);
    for cmd in invalid_commands {
        assert!(
            cmd.validate().is_err(),
            "invalid command must fail static validation: {cmd:?}"
        );
    }
}

#[test]
fn command_json_schema_is_deterministic_complete_filterable_and_documented() {
    let schema = zonda_proto::command_json_schema(None);
    let schema_again = zonda_proto::command_json_schema(None);
    assert_eq!(
        schema, schema_again,
        "command_json_schema() must be deterministic across calls"
    );

    assert_eq!(schema["title"], "Zonda Command");
    let description = schema["description"]
        .as_str()
        .expect("schema description string");
    assert!(
        description.contains("705_600_000"),
        "description: {description}"
    );
    assert!(
        description.contains("Rational"),
        "description: {description}"
    );

    let meta = &schema["x-zonda-meta"];
    assert_eq!(meta["schema_version"], 1);
    assert_eq!(meta["ticks_per_second"], 705_600_000);
    assert!(
        meta["rational_format"].is_object(),
        "x-zonda-meta.rational_format must be an object: {meta}"
    );

    let variants = schema["oneOf"].as_array().expect("oneOf array");
    assert!(!variants.is_empty(), "oneOf must include Command variants");

    let mut all_tags = BTreeSet::new();
    for variant in variants {
        assert_eq!(variant["type"], "object");
        assert_eq!(
            variant["additionalProperties"],
            Value::Bool(false),
            "every Command JSON schema must set additionalProperties: false"
        );
        let title = variant["title"].as_str().expect("variant title string");
        assert!(!title.trim().is_empty());

        let properties = variant["properties"]
            .as_object()
            .expect("variant properties object");
        let type_prop = properties
            .get("type")
            .and_then(Value::as_object)
            .expect("variant properties.type object");
        let tag = type_prop
            .get("const")
            .and_then(Value::as_str)
            .expect("variant properties.type.const string");
        assert!(
            all_tags.insert(tag.to_string()),
            "duplicate Command tag `{tag}` in oneOf"
        );

        let required = variant["required"]
            .as_array()
            .expect("variant required array");
        let required_names: BTreeSet<&str> = required.iter().filter_map(Value::as_str).collect();
        assert!(
            required_names.contains("type"),
            "variant `{tag}` must require `type`"
        );
        for req in &required_names {
            assert!(
                properties.contains_key(*req),
                "variant `{tag}` required field `{req}` missing from properties"
            );
        }

        let examples = variant["examples"]
            .as_array()
            .unwrap_or_else(|| panic!("variant `{tag}` must include examples array"));
        assert!(
            !examples.is_empty(),
            "variant `{tag}` must include at least one example"
        );
        for example in examples {
            assert!(
                example.is_object(),
                "variant `{tag}` example must be an object: {example}"
            );
            assert_eq!(
                example.get("type").and_then(Value::as_str),
                Some(tag),
                "variant `{tag}` example must match its const type tag: {example}"
            );
        }
    }

    let expected_new_tags = [
        "update_layer",
        "remove_layer",
        "remove_page",
        "set_page_background",
        "add_clip",
        "update_clip",
        "remove_clip",
        "remove_track",
        "reorder_track",
        "set_track_visibility",
        "update_timeline",
        "add_audio_track",
        "update_audio_track",
        "remove_audio_track",
        "add_audio_clip",
        "update_audio_clip",
        "remove_audio_clip",
        "set_project_title",
        "update_deliverable",
        "remove_deliverable",
        "remove_composition",
        "delete_variable",
    ];
    for tag in expected_new_tags {
        assert!(
            all_tags.contains(tag),
            "command_json_schema() missing new Command tag `{tag}`; got {all_tags:?}"
        );
    }

    // Filtering matches snake_case, PascalCase, and case-insensitive command names.
    let snake = zonda_proto::command_json_schema(Some("update_layer"));
    let pascal = zonda_proto::command_json_schema(Some("UpdateLayer"));
    let upper = zonda_proto::command_json_schema(Some("UPDATE_LAYER"));
    assert_eq!(snake["oneOf"], pascal["oneOf"]);
    assert_eq!(snake["oneOf"], upper["oneOf"]);
    let filtered_tags = schema_tags(&snake);
    assert_eq!(filtered_tags, vec!["update_layer".to_string()]);
    assert_eq!(snake["title"], "Zonda Command");
    assert_eq!(snake["x-zonda-meta"]["ticks_per_second"], 705_600_000);
    assert_eq!(snake["x-zonda-meta"]["filter"], "update_layer");

    // Category filters return only variants belonging to that category and include expected ones.
    let categories: [(&str, &[&str]); 12] = [
        ("project", &["set_project_title"]),
        ("deliverable", &["update_deliverable", "remove_deliverable"]),
        ("composition", &["remove_composition"]),
        ("page", &["remove_page", "set_page_background"]),
        ("layer", &["update_layer", "remove_layer"]),
        (
            "timeline",
            &[
                "add_clip",
                "update_clip",
                "remove_clip",
                "remove_track",
                "reorder_track",
                "set_track_visibility",
                "update_timeline",
            ],
        ),
        (
            "audio",
            &[
                "add_audio_track",
                "update_audio_track",
                "remove_audio_track",
                "add_audio_clip",
                "update_audio_clip",
                "remove_audio_clip",
            ],
        ),
        ("variable", &["delete_variable"]),
        ("copy_doc", &["upsert_copy_doc", "delete_copy_doc"]),
        ("media", &["add_smart_media", "update_smart_media"]),
        ("transcript", &["register_transcript"]),
        ("restore", &["restore_document", "restore_transcript_docs"]),
    ];
    for (category, expected) in categories {
        let filtered = zonda_proto::command_json_schema(Some(category));
        let tags = schema_tags(&filtered);
        for required in expected {
            assert!(
                tags.contains(&required.to_string()),
                "category `{category}` missing `{required}`; got {tags:?}"
            );
        }
        assert_eq!(
            filtered["x-zonda-meta"]["filter"], category,
            "filtered metadata must record category filter"
        );
        assert!(
            !tags.is_empty(),
            "category filter `{category}` must not be empty"
        );
    }
    assert!(
        !schema_tags(&zonda_proto::command_json_schema(Some("audio")))
            .contains(&"set_project_title".to_string())
    );

    // Unknown filters never panic and yield a valid (empty) oneOf array.
    let unknown = zonda_proto::command_json_schema(Some("no-such-command-or-category"));
    assert_eq!(unknown["title"], "Zonda Command");
    assert_eq!(
        unknown["oneOf"]
            .as_array()
            .expect("unknown filter oneOf array")
            .len(),
        0
    );
}

fn schema_tags(schema: &Value) -> Vec<String> {
    schema["oneOf"]
        .as_array()
        .expect("oneOf array")
        .iter()
        .filter_map(|v| {
            v.get("properties")?
                .get("type")?
                .get("const")?
                .as_str()
                .map(ToOwned::to_owned)
        })
        .collect()
}

#[test]
fn new_diff_ops_roundtrip_validate_and_reject_malformed_layer_updated() {
    let old_layer = text_layer("layer-title", "Before", "en");
    let mut new_layer = old_layer.clone();
    new_layer.name = "Headline After".to_string();
    new_layer.opacity = 0.8;
    new_layer.content = LayerKind::Text {
        text: "After".to_string(),
        language: "es".to_string(),
        style: text_style(44.0),
    };

    let old_clip = sample_clip("clip-a");
    let mut new_clip = old_clip.clone();
    new_clip.name = "Clip A Updated".to_string();
    new_clip.opacity = 0.6;

    let old_audio_clip = sample_audio_clip("audio-clip-a");
    let mut new_audio_clip = old_audio_clip.clone();
    new_audio_clip.gain = 2.5;

    let old_audio_track = sample_audio_track("audio-1");
    let mut new_audio_track = old_audio_track.clone();
    new_audio_track.gain = 1.2;

    let old_timeline = sample_timeline(3);
    let mut new_timeline = old_timeline.clone();
    new_timeline.duration = Ticks::from_seconds(4).expect("4s");
    new_timeline.frame_rate = FrameRate::FPS_60;

    let old_deliverable = sample_deliverable("deliv-main");
    let mut new_deliverable = old_deliverable.clone();
    new_deliverable.name = "Final Export".to_string();
    new_deliverable.format = ExportFormat::Mp4;

    let ops = vec![
        (
            DiffOp::LayerUpdated {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                old_layer: old_layer.clone(),
                new_layer: new_layer.clone(),
            },
            "layer_updated",
        ),
        (
            DiffOp::PageBackgroundUpdated {
                composition_id: "comp-static".to_string(),
                page_id: "page-1".to_string(),
                old_background: ColorRgba::from_u8(0, 0, 0, 255),
                new_background: ColorRgba::from_u8(255, 255, 255, 255),
            },
            "page_background_updated",
        ),
        (
            DiffOp::ClipAdded {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                index: 0,
                clip: old_clip.clone(),
            },
            "clip_added",
        ),
        (
            DiffOp::ClipUpdated {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-a".to_string(),
                old_clip: old_clip.clone(),
                new_clip: new_clip.clone(),
            },
            "clip_updated",
        ),
        (
            DiffOp::ClipRemoved {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                index: 0,
                clip: old_clip,
            },
            "clip_removed",
        ),
        (
            DiffOp::TrackReordered {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                from_index: 0,
                to_index: 1,
            },
            "track_reordered",
        ),
        (
            DiffOp::TrackVisibilityChanged {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                old_visible: true,
                new_visible: false,
            },
            "track_visibility_changed",
        ),
        (
            DiffOp::TimelineUpdated {
                composition_id: "comp-timed".to_string(),
                old_timeline: old_timeline.clone(),
                new_timeline: new_timeline.clone(),
            },
            "timeline_updated",
        ),
        (
            DiffOp::AudioTrackAdded {
                composition_id: "comp-timed".to_string(),
                index: 0,
                track: old_audio_track.clone(),
            },
            "audio_track_added",
        ),
        (
            DiffOp::AudioTrackUpdated {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                old_track: old_audio_track.clone(),
                new_track: new_audio_track,
            },
            "audio_track_updated",
        ),
        (
            DiffOp::AudioTrackRemoved {
                composition_id: "comp-timed".to_string(),
                index: 0,
                track: old_audio_track,
            },
            "audio_track_removed",
        ),
        (
            DiffOp::AudioClipAdded {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                index: 0,
                clip: old_audio_clip.clone(),
            },
            "audio_clip_added",
        ),
        (
            DiffOp::AudioClipUpdated {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                clip_id: "audio-clip-a".to_string(),
                old_clip: old_audio_clip.clone(),
                new_clip: new_audio_clip,
            },
            "audio_clip_updated",
        ),
        (
            DiffOp::AudioClipRemoved {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-1".to_string(),
                index: 0,
                clip: old_audio_clip,
            },
            "audio_clip_removed",
        ),
        (
            DiffOp::ProjectTitleUpdated {
                old_title: "Old Title".to_string(),
                new_title: "New Title".to_string(),
            },
            "project_title_updated",
        ),
        (
            DiffOp::DeliverableUpdated {
                deliverable_id: "deliv-main".to_string(),
                old_deliverable: old_deliverable.clone(),
                new_deliverable: new_deliverable.clone(),
            },
            "deliverable_updated",
        ),
    ];
    assert_eq!(ops.len(), 16);

    let mut serialized_ops = Vec::new();
    for (op, expected_tag) in &ops {
        op.validate()
            .unwrap_or_else(|err| panic!("diff op `{expected_tag}` must validate: {err}"));
        let value = serde_json::to_value(op).expect("serialize diff op");
        assert_eq!(
            value.get("op").and_then(Value::as_str),
            Some(*expected_tag),
            "DiffOp serde tag mismatch"
        );
        let decoded: DiffOp = serde_json::from_value(value.clone()).expect("deserialize diff op");
        assert_eq!(&decoded, op);
        assert_eq!(
            serde_json::to_value(&decoded).expect("reserialize diff op"),
            value
        );
        serialized_ops.push(value);
    }

    let mut diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "All new DiffOps".to_string(),
        ops: Vec::new(),
    };
    diff.ops = ops.into_iter().map(|(op, _)| op).collect();
    let diff_json = diff
        .to_json_pretty()
        .expect("serialize diff with all new ops");
    let diff_decoded = DocumentDiff::from_json_str(&diff_json).expect("parse diff");
    assert_eq!(diff_decoded, diff);
    assert_eq!(
        diff_decoded.to_json_pretty().expect("reserialize diff"),
        diff_json
    );

    // Adversarial: malformed new diff ops fail static validation or JSON parsing.
    let mut bad_new_layer = new_layer.clone();
    bad_new_layer.opacity = 1.75;
    assert!(
        DiffOp::LayerUpdated {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            old_layer: old_layer.clone(),
            new_layer: bad_new_layer,
        }
        .validate()
        .is_err(),
        "LayerUpdated with out-of-range opacity must fail validation"
    );

    assert!(
        DiffOp::PageBackgroundUpdated {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            old_background: ColorRgba::from_u8(0, 0, 0, 255),
            new_background: ColorRgba {
                r: f32::NAN,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
        }
        .validate()
        .is_err(),
        "PageBackgroundUpdated with non-finite color must fail validation"
    );

    assert!(
        DiffOp::TimelineUpdated {
            composition_id: "comp-timed".to_string(),
            old_timeline: old_timeline.clone(),
            new_timeline: Timeline {
                duration: Ticks::ZERO,
                ..new_timeline.clone()
            },
        }
        .validate()
        .is_err(),
        "TimelineUpdated with non-positive duration must fail validation"
    );

    let bad_old_deliverable = sample_deliverable("");
    assert!(
        DiffOp::DeliverableUpdated {
            deliverable_id: "deliv-main".to_string(),
            old_deliverable: bad_old_deliverable,
            new_deliverable,
        }
        .validate()
        .is_err(),
        "DeliverableUpdated with invalid old deliverable must fail validation"
    );

    let mut layer_updated_value = serialized_ops.remove(0);
    layer_updated_value
        .as_object_mut()
        .expect("diff op object")
        .insert("unexpected".to_string(), Value::Bool(true));
    assert!(
        serde_json::from_value::<DiffOp>(layer_updated_value).is_err(),
        "unknown field on DiffOp::LayerUpdated must be rejected"
    );

    let _ = Value::Bool(true);
}
