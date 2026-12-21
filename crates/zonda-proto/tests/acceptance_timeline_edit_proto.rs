use zonda_doc::{Clip, Transform2D};
use zonda_proto::{
    Command, DiffKind, DiffOp, DocumentDiff, ProtoError, ProtoParseLimits, RippleDeleteTarget,
    TrackClipsTransition, Transaction,
};
use zonda_time::{Rational, Ticks, TimeRange};

fn sample_clip(id: &str, timeline_in: Ticks, duration: Ticks, source_in: Ticks) -> Clip {
    Clip {
        id: id.to_string(),
        name: format!("Clip {id}"),
        media_id: "media-v1".to_string(),
        timeline_in,
        duration,
        source_in,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform: Transform2D {
            x: 64.0,
            y: 48.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
    }
}

#[test]
fn timeline_edit_commands_and_diffs_roundtrip_with_exact_ticks_and_ranges() {
    let f10 = Ticks::new(235_200_000);
    let f15 = Ticks::new(352_800_000);
    let f20 = Ticks::new(470_400_000);
    let one_sec = Ticks::from_seconds(1).expect("1s");

    let tx = Transaction::new(
        "Timeline edit sequence",
        vec![
            Command::SplitClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-main".to_string(),
                split_at: f10,
                new_clip_id: "clip-right".to_string(),
                new_clip_name: Some("Right Half".to_string()),
            },
            Command::TrimClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                timeline_in: f15,
                duration: f15,
                source_in: f15,
            },
            Command::MoveClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                target_track_id: Some("track-v2".to_string()),
                new_timeline_in: f20,
            },
            Command::RippleDelete {
                composition_id: "comp-video".to_string(),
                target: RippleDeleteTarget::Clip {
                    track_id: "track-v1".to_string(),
                    clip_id: "clip-main".to_string(),
                },
            },
            Command::RippleDelete {
                composition_id: "comp-video".to_string(),
                target: RippleDeleteTarget::Range {
                    track_id: None,
                    range: TimeRange::new(Ticks::ZERO, f10).expect("range"),
                },
            },
        ],
    )
    .expect("valid timeline transaction");

    let rendered = tx.to_json_pretty().expect("serialize tx");
    let parsed = Transaction::from_json_str(&rendered).expect("deserialize tx");
    assert_eq!(parsed, tx);
    assert_eq!(parsed.to_json_pretty().expect("reserialize"), rendered);

    let diff = DocumentDiff {
        base_revision: 0,
        revision: 1,
        kind: DiffKind::Commit,
        label: "Timeline edit diffs".to_string(),
        ops: vec![
            DiffOp::ClipSplit {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-main".to_string(),
                clip_index: 0,
                old_duration: one_sec,
                left_duration: f10,
                right_clip: sample_clip("clip-right", f10, f20, f10),
            },
            DiffOp::ClipTrimmed {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                old_timeline_in: f10,
                old_duration: f20,
                old_source_in: f10,
                new_timeline_in: f15,
                new_duration: f15,
                new_source_in: f15,
            },
            DiffOp::ClipMoved {
                composition_id: "comp-video".to_string(),
                from_track_id: "track-v1".to_string(),
                from_index: 1,
                to_track_id: "track-v2".to_string(),
                to_index: 0,
                clip_id: "clip-right".to_string(),
                old_timeline_in: f15,
                new_timeline_in: f20,
            },
            DiffOp::TimelineRippleApplied {
                composition_id: "comp-video".to_string(),
                removed_range: TimeRange::new(Ticks::ZERO, f10).expect("range"),
                track_transitions: vec![TrackClipsTransition {
                    track_id: "track-v1".to_string(),
                    old_clips: vec![sample_clip("clip-main", Ticks::ZERO, f10, Ticks::ZERO)],
                    new_clips: Vec::new(),
                }],
                audio_track_transitions: Vec::new(),
                timed_shape_transitions: Vec::new(),
            },
        ],
    };
    let diff_json = diff.to_json_pretty().expect("serialize diff");
    let diff_parsed = DocumentDiff::from_json_str(&diff_json).expect("parse diff");
    assert_eq!(diff_parsed, diff);
}

#[test]
fn adversarial_timeline_commands_reject_floats_negative_ticks_empty_ranges_and_overflows() {
    // 1. Raw floating-point timestamps must never be accepted in JSON.
    let float_payloads = [
        r#"{"type":"trim_clip","composition_id":"c1","track_id":"t1","clip_id":"k1","timeline_in":1.5,"duration":100,"source_in":0}"#,
        r#"{"type":"split_clip","composition_id":"c1","track_id":"t1","clip_id":"k1","split_at":0.5,"new_clip_id":"k2"}"#,
        r#"{"type":"move_clip","composition_id":"c1","track_id":"t1","clip_id":"k1","new_timeline_in":2.25}"#,
        r#"{"type":"ripple_delete","composition_id":"c1","target":{"mode":"range","range":{"start":0,"end":1.25}}}"#,
    ];
    for payload in float_payloads {
        assert!(
            Command::from_json_str(payload).is_err(),
            "float payload must be rejected: {payload}"
        );
    }

    // 2. Negative start, zero/negative duration, negative source_in, and i64 overflow.
    let invalid_commands = [
        Command::TrimClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            timeline_in: Ticks::new(-1),
            duration: Ticks::new(100),
            source_in: Ticks::ZERO,
        },
        Command::TrimClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: Ticks::ZERO,
            source_in: Ticks::ZERO,
        },
        Command::TrimClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: Ticks::new(-10),
            source_in: Ticks::ZERO,
        },
        Command::TrimClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: Ticks::new(100),
            source_in: Ticks::new(-1),
        },
        Command::TrimClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            timeline_in: Ticks::new(i64::MAX),
            duration: Ticks::new(1),
            source_in: Ticks::ZERO,
        },
        Command::SplitClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            split_at: Ticks::new(-1),
            new_clip_id: "k2".to_string(),
            new_clip_name: None,
        },
        Command::SplitClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            split_at: Ticks::new(100),
            new_clip_id: "../escape".to_string(),
            new_clip_name: None,
        },
        Command::MoveClip {
            composition_id: "c1".to_string(),
            track_id: "t1".to_string(),
            clip_id: "k1".to_string(),
            target_track_id: None,
            new_timeline_in: Ticks::new(-5),
        },
        Command::RippleDelete {
            composition_id: "c1".to_string(),
            target: RippleDeleteTarget::Range {
                track_id: None,
                range: TimeRange::new(Ticks::new(100), Ticks::new(100)).expect("empty range"),
            },
        },
        Command::RippleDelete {
            composition_id: "c1".to_string(),
            target: RippleDeleteTarget::Range {
                track_id: Some("t1".to_string()),
                range: TimeRange::new(Ticks::new(-10), Ticks::new(100)).expect("neg start range"),
            },
        },
    ];
    for cmd in invalid_commands {
        assert!(
            cmd.validate().is_err(),
            "invalid command must be rejected: {cmd:?}"
        );
    }

    // 3. Inverted range and unknown fields rejected at JSON parse time.
    let inverted = r#"{"type":"ripple_delete","composition_id":"c1","target":{"mode":"range","range":{"start":500,"end":100}}}"#;
    assert!(Command::from_json_str(inverted).is_err());

    let unknown_field = r#"{"type":"move_clip","composition_id":"c1","track_id":"t1","clip_id":"k1","new_timeline_in":0,"extra":true}"#;
    assert!(Command::from_json_str(unknown_field).is_err());

    // 4. Bounded size limit rejects oversized timeline payload before decode.
    let small_limits = ProtoParseLimits {
        max_bytes: 32,
        max_depth: 16,
        max_commands: 16,
    };
    let valid_json = r#"{"type":"move_clip","composition_id":"c1","track_id":"t1","clip_id":"k1","new_timeline_in":0}"#;
    assert!(matches!(
        Command::from_json_bytes_with_limits(valid_json.as_bytes(), small_limits),
        Err(ProtoError::PayloadTooLarge { .. })
    ));
}
