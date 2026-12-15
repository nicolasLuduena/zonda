use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, DocError,
    MAX_AUDIO_TRACKS, MediaKind, MediaStorage, SmartMedia, Timeline, Track, TrackKind,
    Transform2D, eval_audio_plan, init_project_in_dir,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn make_audio_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.wav"),
        sha256: "e".repeat(64),
        size_bytes: 4_096,
        width: 0,
        height: 0,
        duration: None,
    }
}

fn make_video_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "f".repeat(64),
        size_bytes: 8_192,
        width: 128,
        height: 96,
        duration: None,
    }
}

#[test]
fn duplicate_track_and_clip_ids_across_video_and_audio_tracks_are_rejected() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) =
        init_project_in_dir(&tmp.path().join("dup-ids"), "Dup IDs", "2026-12-15T10:00:00Z")
            .expect("init");
    project.media.insert("v1".to_string(), make_video_media("v1"));
    project.media.insert("a1".to_string(), make_audio_media("a1"));

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "shared-track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "shared-clip".to_string(),
                            name: "VClip".to_string(),
                            media_id: "v1".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );

    // Colliding track ID with video track must fail.
    let err_track = project
        .add_audio_track(
            "comp",
            AudioTrack {
                id: "shared-track".to_string(),
                name: "Colliding Track".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![],
            },
        )
        .expect_err("duplicate track id across video and audio must fail");
    assert!(matches!(err_track, DocError::InvalidField { .. }));

    // Colliding clip ID with video clip must fail.
    let err_clip = project
        .add_audio_track(
            "comp",
            AudioTrack {
                id: "audio-track-1".to_string(),
                name: "Colliding Clip".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "shared-clip".to_string(),
                    name: "AClip".to_string(),
                    media_id: "a1".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: one_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect_err("duplicate clip id across video and audio must fail");
    assert!(matches!(err_clip, DocError::InvalidField { .. }));
}

#[test]
fn audio_track_count_limit_and_video_track_rejecting_audio_media_are_enforced() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) =
        init_project_in_dir(&tmp.path().join("limits"), "Limits", "2026-12-15T10:00:00Z")
            .expect("init");
    project.media.insert("a1".to_string(), make_audio_media("a1"));

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![],
                },
            },
        },
    );

    for i in 0..MAX_AUDIO_TRACKS {
        project
            .add_audio_track(
                "comp",
                AudioTrack {
                    id: format!("at-{i}"),
                    name: format!("Audio {i}"),
                    gain: 1.0,
                    muted: false,
                    clips: vec![],
                },
            )
            .expect("add within limit");
    }
    assert!(
        project
            .add_audio_track(
                "comp",
                AudioTrack {
                    id: "at-overflow".to_string(),
                    name: "Overflow".to_string(),
                    gain: 1.0,
                    muted: false,
                    clips: vec![],
                },
            )
            .is_err()
    );

    let plan = eval_audio_plan(&project, "comp").expect("eval empty tracks plan");
    assert!(plan.has_explicit_audio_tracks);
    assert!(plan.spans.is_empty());

    // Video track referencing Audio SmartMedia must fail validation.
    let bad_timeline = Timeline {
        width: 128,
        height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        frame_rate: FrameRate::FPS_30,
        duration: one_sec,
        tracks: vec![Track {
            id: "tv".to_string(),
            name: "Video".to_string(),
            kind: TrackKind::Video,
            visible: true,
            clips: vec![Clip {
                id: "cv".to_string(),
                name: "Audio On Video".to_string(),
                media_id: "a1".to_string(),
                timeline_in: Ticks::ZERO,
                duration: one_sec,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                opacity: 1.0,
                transform: Transform2D {
                    x: 64.0,
                    y: 48.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    rotation_deg: 0.0,
                },
            }],
        }],
    };
    assert!(bad_timeline.validate(&project.media).is_err());

    // Static image layer referencing Audio SmartMedia must fail validation.
    let bad_layer = zonda_doc::Layer {
        id: "l-audio".to_string(),
        name: "Audio On Image Layer".to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x: 32.0,
            y: 32.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: zonda_doc::LayerKind::Image {
            media_id: "a1".to_string(),
        },
    };
    assert!(bad_layer.validate(&project.media).is_err());
}
