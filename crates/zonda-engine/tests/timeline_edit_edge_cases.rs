use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer, MediaKind, MediaStorage,
    Project, SmartMedia, Timeline, Track, TrackKind, TranscriptAsset, Transform2D, eval,
};
use zonda_engine::{CommandBus, EngineError};
use zonda_proto::{Command, RippleDeleteTarget, Transaction};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};

fn default_transform() -> Transform2D {
    Transform2D {
        x: 64.0,
        y: 48.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn make_video(id: &str, duration: Option<Ticks>) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "a".repeat(64),
        size_bytes: 2048,
        width: 128,
        height: 96,
        duration,
    }
}

fn make_image(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.png"),
        sha256: "b".repeat(64),
        size_bytes: 256,
        width: 32,
        height: 32,
        duration: None,
    }
}

#[test]
fn rational_playback_rate_enforces_exact_source_bounds_and_split_alignment() {
    let mut project = Project::new("Rational Edge", "2026-12-15T12:00:00Z").expect("new");
    let media_dur = Ticks::new(100);
    let timeline_dur = Ticks::new(1_000);
    project
        .media
        .insert("v1".to_string(), make_video("v1", Some(media_dur)));

    let clip = Clip {
        id: "c1".to_string(),
        name: "Slow Mo".to_string(),
        media_id: "v1".to_string(),
        timeline_in: Ticks::ZERO,
        duration: Ticks::new(240), // 240 * (1/3) = 80 <= 100
        source_in: Ticks::ZERO,
        playback_rate: Rational::new(1, 3).expect("1/3"),
        opacity: 1.0,
        transform: default_transform(),
    };
    assert_eq!(clip.source_out().expect("source_out"), Ticks::new(80));

    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Slow Mo".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: timeline_dur,
                    tracks: vec![Track {
                        id: "t1".to_string(),
                        name: "V1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![clip],
                    }],
                },
            },
        },
    );

    let mut bus = CommandBus::new(project).expect("bus");

    // Exact rational ceiling: 300 * (1/3) = 100 == media_dur -> OK.
    let tx_exact = Transaction::single(
        "Trim to exact media duration",
        Command::TrimClip {
            composition_id: "comp".to_string(),
            track_id: "t1".to_string(),
            clip_id: "c1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: Ticks::new(300),
            source_in: Ticks::ZERO,
        },
    )
    .expect("tx_exact");
    bus.commit(tx_exact, "2026-12-15T12:01:00Z")
        .expect("exact 300*(1/3)=100 must succeed");

    // 301 * (1/3) = 100.333... > 100 even though floor(301/3) == 100 -> REJECTED!
    let tx_overflow = Transaction::single(
        "Trim past exact rational media duration",
        Command::TrimClip {
            composition_id: "comp".to_string(),
            track_id: "t1".to_string(),
            clip_id: "c1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: Ticks::new(301),
            source_in: Ticks::ZERO,
        },
    )
    .expect("tx_overflow");
    assert!(matches!(
        bus.commit(tx_overflow, "2026-12-15T12:01:01Z"),
        Err(EngineError::SourceBoundsOutOfRange { .. })
    ));

    // Split at non-multiple of 3 (100 * 1/3 is fractional) -> rejected for exact tick continuity.
    let tx_bad_split = Transaction::single(
        "Fractional split",
        Command::SplitClip {
            composition_id: "comp".to_string(),
            track_id: "t1".to_string(),
            clip_id: "c1".to_string(),
            split_at: Ticks::new(100),
            new_clip_id: "c2".to_string(),
            new_clip_name: None,
        },
    )
    .expect("tx_bad_split");
    assert!(matches!(
        bus.commit(tx_bad_split, "2026-12-15T12:01:02Z"),
        Err(EngineError::InvalidTimelineEdit { .. })
    ));

    // Split at exact multiple of 3 (150 * 1/3 = 50) -> succeeds with exact continuity!
    let tx_good_split = Transaction::single(
        "Exact rational split",
        Command::SplitClip {
            composition_id: "comp".to_string(),
            track_id: "t1".to_string(),
            clip_id: "c1".to_string(),
            split_at: Ticks::new(150),
            new_clip_id: "c2".to_string(),
            new_clip_name: None,
        },
    )
    .expect("tx_good_split");
    bus.commit(tx_good_split, "2026-12-15T12:01:03Z")
        .expect("exact multiple of 3 must succeed");

    for tick in [149_i64, 150, 151, 152, 153] {
        let frame = eval(bus.project(), "comp", Ticks::new(tick)).expect("eval");
        match &frame.layers[0] {
            EvaluatedLayer::Video(v) => {
                assert_eq!(v.source_time, Ticks::new(tick / 3));
            }
            other => panic!("expected video, got {other:?}"),
        }
    }
}

#[test]
fn ripple_delete_range_handles_straddling_partial_edges_all_tracks_and_id_collisions() {
    let mut project = Project::new("Ripple Range Edge", "2026-12-15T12:00:00Z").expect("new");
    let ten_secs = Ticks::from_seconds(10).expect("10s");
    project
        .media
        .insert("v1".to_string(), make_video("v1", Some(ten_secs)));
    project.media.insert("img".to_string(), make_image("img"));

    let s = |n: i64| Ticks::from_seconds(n).expect("s");

    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Multi".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ten_secs,
                    tracks: vec![
                        Track {
                            id: "t-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![
                                // Straddles [2s, 4s) completely!
                                Clip {
                                    id: "c1".to_string(),
                                    name: "Long".to_string(),
                                    media_id: "v1".to_string(),
                                    timeline_in: Ticks::ZERO,
                                    duration: s(6),
                                    source_in: s(1),
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                                // Existing clip with colliding ID `c1-r` downstream at [7s, 9s).
                                Clip {
                                    id: "c1-r".to_string(),
                                    name: "Existing Suffix".to_string(),
                                    media_id: "v1".to_string(),
                                    timeline_in: s(7),
                                    duration: s(2),
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                            ],
                        },
                        Track {
                            id: "t-ov".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![
                                // Left-edge partial overlap with [2s, 4s): [1s, 3s) -> trimmed to [1s, 2s).
                                Clip {
                                    id: "ov-left".to_string(),
                                    name: "Left".to_string(),
                                    media_id: "img".to_string(),
                                    timeline_in: s(1),
                                    duration: s(2),
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                                // Right-edge partial overlap with [2s, 4s): [3s, 5s) -> trimmed & shifted to [2s, 3s).
                                Clip {
                                    id: "ov-right".to_string(),
                                    name: "Right".to_string(),
                                    media_id: "img".to_string(),
                                    timeline_in: s(3),
                                    duration: s(2),
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                            ],
                        },
                    ],
                },
            },
        },
    );

    let initial_json = project.to_json_pretty().expect("json");
    let mut bus = CommandBus::new(project).expect("bus");

    // Ripple delete [2s, 4s) across ALL tracks (`track_id: None`).
    let tx = Transaction::single(
        "All-track ripple delete [2s, 4s)",
        Command::RippleDelete {
            composition_id: "comp".to_string(),
            target: RippleDeleteTarget::Range {
                track_id: None,
                range: TimeRange::new(s(2), s(4)).expect("range"),
            },
        },
    )
    .expect("tx");
    bus.commit(tx, "2026-12-15T12:02:00Z").expect("commit");

    let CompositionKind::Timed { timeline } = &bus.project().compositions["comp"].body else {
        panic!("expected timed comp");
    };

    // Track t-v1:
    // - c1 left piece: [0, 2s), source_in = 1s
    // - c1-r2 right piece (disambiguated because `c1-r` already existed!): [2s, 4s), source_in = 5s
    // - c1-r downstream shifted left by 2s: [5s, 7s)
    let v_clips = &timeline.tracks[0].clips;
    assert_eq!(v_clips.len(), 3);
    assert_eq!(v_clips[0].id, "c1");
    assert_eq!(v_clips[0].timeline_in, Ticks::ZERO);
    assert_eq!(v_clips[0].duration, s(2));
    assert_eq!(v_clips[0].source_in, s(1));

    assert_eq!(v_clips[1].id, "c1-r2");
    assert_eq!(v_clips[1].timeline_in, s(2));
    assert_eq!(v_clips[1].duration, s(2));
    assert_eq!(v_clips[1].source_in, s(5));

    assert_eq!(v_clips[2].id, "c1-r");
    assert_eq!(v_clips[2].timeline_in, s(5));
    assert_eq!(v_clips[2].duration, s(2));

    // Track t-ov:
    // - ov-left trimmed to [1s, 2s)
    // - ov-right trimmed & shifted to [2s, 3s)
    let ov_clips = &timeline.tracks[1].clips;
    assert_eq!(ov_clips.len(), 2);
    assert_eq!(ov_clips[0].timeline_in, s(1));
    assert_eq!(ov_clips[0].duration, s(1));
    assert_eq!(ov_clips[1].timeline_in, s(2));
    assert_eq!(ov_clips[1].duration, s(1));

    // Undo restores exact byte-identical zonda.json, Redo replays cleanly.
    let edited_json = bus.project().to_json_pretty().expect("edited json");
    bus.undo().expect("undo");
    assert_eq!(bus.project().to_json_pretty().expect("undone"), initial_json);
    bus.redo().expect("redo");
    assert_eq!(bus.project().to_json_pretty().expect("redone"), edited_json);
}

#[test]
fn overlay_clip_trim_and_same_track_move_and_duplicate_id_across_tracks_are_enforced() {
    let mut project = Project::new("Overlay & Move", "2026-12-15T12:00:00Z").expect("new");
    let five_secs = Ticks::from_seconds(5).expect("5s");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");
    let three_secs = Ticks::from_seconds(3).expect("3s");

    project
        .media
        .insert("v1".to_string(), make_video("v1", Some(five_secs)));
    project.media.insert("img".to_string(), make_image("img"));

    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Test".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: five_secs,
                    tracks: vec![
                        Track {
                            id: "t-v1".to_string(),
                            name: "V1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![
                                Clip {
                                    id: "c1".to_string(),
                                    name: "C1".to_string(),
                                    media_id: "v1".to_string(),
                                    timeline_in: Ticks::ZERO,
                                    duration: one_sec,
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                                Clip {
                                    id: "c2".to_string(),
                                    name: "C2".to_string(),
                                    media_id: "v1".to_string(),
                                    timeline_in: two_secs,
                                    duration: one_sec,
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                            ],
                        },
                        Track {
                            id: "t-ov1".to_string(),
                            name: "OV1".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "ov1".to_string(),
                                name: "OV1".to_string(),
                                media_id: "img".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: one_sec,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                        Track {
                            id: "t-ov2".to_string(),
                            name: "OV2".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: Vec::new(),
                        },
                    ],
                },
            },
        },
    );

    let initial_json = project.to_json_pretty().expect("json");
    let mut bus = CommandBus::new(project).expect("bus");

    // 1. Splitting c1 with new_clip_id == "ov1" (exists on ANOTHER track!) must reject DuplicateId.
    let tx_dup = Transaction::single(
        "Cross-track dup id",
        Command::SplitClip {
            composition_id: "comp".to_string(),
            track_id: "t-v1".to_string(),
            clip_id: "c1".to_string(),
            split_at: Ticks::from_millis(500).expect("500ms"),
            new_clip_id: "ov1".to_string(),
            new_clip_name: None,
        },
    )
    .expect("tx_dup");
    assert!(matches!(
        bus.commit(tx_dup, "2026-12-15T12:01:00Z"),
        Err(EngineError::DuplicateId { kind: "clip", .. })
    ));

    // 2. Moving overlay clip onto video track rejects IncompatibleTrackKind.
    let tx_bad_ov = Transaction::single(
        "Overlay onto video",
        Command::MoveClip {
            composition_id: "comp".to_string(),
            track_id: "t-ov1".to_string(),
            clip_id: "ov1".to_string(),
            target_track_id: Some("t-v1".to_string()),
            new_timeline_in: three_secs,
        },
    )
    .expect("tx_bad_ov");
    assert!(matches!(
        bus.commit(tx_bad_ov, "2026-12-15T12:01:01Z"),
        Err(EngineError::IncompatibleTrackKind { .. })
    ));

    // 3. Compound: trim overlay clip, move overlay clip to t-ov2, move c1 after c2 on same track.
    let tx_ok = Transaction::new(
        "Overlay trim/move + same-track reorder",
        vec![
            Command::TrimClip {
                composition_id: "comp".to_string(),
                track_id: "t-ov1".to_string(),
                clip_id: "ov1".to_string(),
                timeline_in: one_sec,
                duration: two_secs,
                source_in: Ticks::ZERO,
            },
            Command::MoveClip {
                composition_id: "comp".to_string(),
                track_id: "t-ov1".to_string(),
                clip_id: "ov1".to_string(),
                target_track_id: Some("t-ov2".to_string()),
                new_timeline_in: two_secs,
            },
            Command::MoveClip {
                composition_id: "comp".to_string(),
                track_id: "t-v1".to_string(),
                clip_id: "c1".to_string(),
                target_track_id: None,
                new_timeline_in: three_secs,
            },
        ],
    )
    .expect("tx_ok");
    bus.commit(tx_ok, "2026-12-15T12:01:02Z").expect("commit");
    bus.undo().expect("undo");
    assert_eq!(bus.project().to_json_pretty().expect("undone"), initial_json);
    bus.redo().expect("redo");
}

#[test]
fn smart_media_validation_rejects_image_duration_and_non_positive_video_duration() {
    let mut bad_img = make_image("img-bad");
    bad_img.duration = Some(Ticks::from_seconds(1).expect("1s"));
    assert!(bad_img.validate().is_err());

    let zero_vid = make_video("vid-zero", Some(Ticks::ZERO));
    assert!(zero_vid.validate().is_err());

    let neg_vid = make_video("vid-neg", Some(Ticks::new(-5)));
    assert!(neg_vid.validate().is_err());
}

#[test]
fn caption_track_supports_trim_split_move_and_ripple_delete_and_rejects_cross_kind_move() {
    let mut project = Project::new("Caption Edits", "2026-12-15T12:00:00Z").expect("new");
    let four_secs = Ticks::from_seconds(4).expect("4s");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");

    project
        .media
        .insert("v1".to_string(), make_video("v1", Some(four_secs)));
    project.transcripts.insert(
        "tr-1".to_string(),
        TranscriptAsset {
            id: "tr-1".to_string(),
            source_media_id: Some("v1".to_string()),
            language: "en".to_string(),
            asset_path: "assets/transcripts/tr-1.json".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 256,
            word_count: 4,
            duration: two_secs,
        },
    );

    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Subtitled".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: four_secs,
                    tracks: vec![
                        Track {
                            id: "t-v1".to_string(),
                            name: "V1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: Vec::new(),
                        },
                        Track {
                            id: "t-cap1".to_string(),
                            name: "Captions 1".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: vec![Clip {
                                id: "cap-1".to_string(),
                                name: "Hello world".to_string(),
                                media_id: "tr-1".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: two_secs,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                        Track {
                            id: "t-cap2".to_string(),
                            name: "Captions 2".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: Vec::new(),
                        },
                    ],
                },
            },
        },
    );

    let initial_json = project.to_json_pretty().expect("json");
    let mut bus = CommandBus::new(project).expect("bus");

    // Moving a caption clip onto a video track must reject IncompatibleTrackKind.
    let bad_move = Transaction::single(
        "Caption to video",
        Command::MoveClip {
            composition_id: "comp".to_string(),
            track_id: "t-cap1".to_string(),
            clip_id: "cap-1".to_string(),
            target_track_id: Some("t-v1".to_string()),
            new_timeline_in: Ticks::ZERO,
        },
    )
    .expect("bad_move");
    assert!(matches!(
        bus.commit(bad_move, "2026-12-15T12:01:00Z"),
        Err(EngineError::IncompatibleTrackKind { .. })
    ));

    // Split -> Trim -> Move (Caption -> Caption) -> RippleDelete on Caption tracks.
    let tx = Transaction::new(
        "Caption timeline edits",
        vec![
            Command::SplitClip {
                composition_id: "comp".to_string(),
                track_id: "t-cap1".to_string(),
                clip_id: "cap-1".to_string(),
                split_at: one_sec,
                new_clip_id: "cap-2".to_string(),
                new_clip_name: Some("world".to_string()),
            },
            Command::TrimClip {
                composition_id: "comp".to_string(),
                track_id: "t-cap1".to_string(),
                clip_id: "cap-2".to_string(),
                timeline_in: one_sec,
                duration: Ticks::from_millis(500).expect("500ms"),
                source_in: one_sec,
            },
            Command::MoveClip {
                composition_id: "comp".to_string(),
                track_id: "t-cap1".to_string(),
                clip_id: "cap-2".to_string(),
                target_track_id: Some("t-cap2".to_string()),
                new_timeline_in: two_secs,
            },
            Command::RippleDelete {
                composition_id: "comp".to_string(),
                target: RippleDeleteTarget::Clip {
                    track_id: "t-cap1".to_string(),
                    clip_id: "cap-1".to_string(),
                },
            },
        ],
    )
    .expect("tx");
    bus.commit(tx, "2026-12-15T12:01:01Z").expect("commit");
    bus.undo().expect("undo");
    assert_eq!(bus.project().to_json_pretty().expect("undone"), initial_json);
    bus.redo().expect("redo");
}
