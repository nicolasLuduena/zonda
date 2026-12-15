use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable, DocError,
    EvaluatedLayer, ExportFormat, MAX_AUDIO_GAIN, MediaKind, MediaStorage, Page, SmartMedia,
    Timeline, Track, TrackKind, Transform2D, eval, eval_audio_plan, eval_deliverable_at,
    import_image_copy, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .to_path_buf()
}

fn sample_image_fixture() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn make_video_smart_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "b".repeat(64),
        size_bytes: 4_096,
        width: 128,
        height: 96,
        duration: None,
    }
}

fn make_audio_smart_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.wav"),
        sha256: "c".repeat(64),
        size_bytes: 16_384,
        width: 0,
        height: 0,
        duration: None,
    }
}

#[test]
fn audio_tracks_and_clips_roundtrip_and_evaluate_deterministically_with_exact_ticks_gain_and_mute()
{
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("audio-model");
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Audio Model", "2026-12-15T10:00:00Z")
            .expect("init project");

    project
        .media
        .insert("media-video".to_string(), make_video_smart_media("media-video"));
    project
        .media
        .insert("media-a1".to_string(), make_audio_smart_media("media-a1"));
    project
        .media
        .insert("media-a2".to_string(), make_audio_smart_media("media-a2"));

    let two_secs = Ticks::from_seconds(2).expect("2s");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let trim_in = Ticks::from_millis(250).expect("250ms");

    project.compositions.insert(
        "comp-av".to_string(),
        Composition {
            id: "comp-av".to_string(),
            name: "Audio Video Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![Track {
                        id: "track-video".to_string(),
                        name: "Video Base".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-video".to_string(),
                            name: "Main Video".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: two_secs,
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

    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-audio-1".to_string(),
                name: "Dialogue".to_string(),
                gain: 0.8,
                muted: false,
                clips: vec![
                    AudioClip {
                        id: "clip-audio-1".to_string(),
                        name: "Voice A".to_string(),
                        media_id: "media-a1".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration: one_sec,
                        source_in: trim_in,
                        playback_rate: Rational::ONE,
                        gain: 0.5,
                        muted: false,
                    },
                    AudioClip {
                        id: "clip-audio-muted".to_string(),
                        name: "Muted Breath".to_string(),
                        media_id: "media-a1".to_string(),
                        timeline_in: one_sec,
                        duration: half_sec,
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        gain: 1.0,
                        muted: true,
                    },
                ],
            },
        )
        .expect("add audio track 1");

    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-audio-2".to_string(),
                name: "Music Bed".to_string(),
                gain: 0.5,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-audio-2".to_string(),
                    name: "Music Overlap".to_string(),
                    media_id: "media-a2".to_string(),
                    timeline_in: half_sec,
                    duration: one_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::new(2, 1).expect("2x"),
                    gain: 1.5,
                    muted: false,
                }],
            },
        )
        .expect("add audio track 2");

    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-audio-muted".to_string(),
                name: "Muted Scratch".to_string(),
                gain: 1.0,
                muted: true,
                clips: vec![AudioClip {
                    id: "clip-audio-scratch".to_string(),
                    name: "Scratch".to_string(),
                    media_id: "media-video".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: two_secs,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add muted track");

    project.deliverables.insert(
        "deliv-av".to_string(),
        Deliverable {
            id: "deliv-av".to_string(),
            name: "Master AV".to_string(),
            composition_id: "comp-av".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // Deterministic save -> reload -> re-save roundtrip.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save");
    let bytes_a = fs::read(&saved_path).expect("read a");
    let (_, reloaded) = load_project_dir(&canonical_dir).expect("reload");
    assert_eq!(reloaded, project);
    save_project_dir(&canonical_dir, &reloaded).expect("resave");
    let bytes_b = fs::read(&saved_path).expect("read b");
    assert_eq!(bytes_a, bytes_b);

    // At t = 250ms: video clip + clip-audio-1 active (source_time = 250ms + 250ms = 500ms, gain = 0.8 * 0.5 = 0.4).
    let f_early = eval(&reloaded, "comp-av", trim_in).expect("eval 250ms");
    let early_audio: Vec<_> = f_early
        .layers
        .iter()
        .filter_map(|l| match l {
            EvaluatedLayer::Audio(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(early_audio.len(), 1);
    assert_eq!(early_audio[0].track_id, "track-audio-1");
    assert_eq!(early_audio[0].clip_id, "clip-audio-1");
    assert_eq!(early_audio[0].source_time, half_sec);
    assert!((early_audio[0].effective_gain - 0.4).abs() < 1e-6);

    // At t = 750ms: both clip-audio-1 and clip-audio-2 overlap across tracks; muted track excluded.
    let t_overlap = Ticks::from_millis(750).expect("750ms");
    let f_overlap = eval_deliverable_at(&reloaded, "deliv-av", t_overlap).expect("eval 750ms");
    let overlap_audio: Vec<_> = f_overlap
        .layers
        .iter()
        .filter_map(|l| match l {
            EvaluatedLayer::Audio(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(overlap_audio.len(), 2);
    assert_eq!(overlap_audio[0].clip_id, "clip-audio-1");
    assert_eq!(overlap_audio[0].source_time, one_sec);
    assert_eq!(overlap_audio[1].clip_id, "clip-audio-2");
    // 250ms into clip-audio-2 at 2x playback rate => 500ms source_time, effective gain = 0.5 * 1.5 = 0.75.
    assert_eq!(overlap_audio[1].source_time, half_sec);
    assert!((overlap_audio[1].effective_gain - 0.75).abs() < 1e-6);

    // At t = 1750ms: outside all unmuted audio clips (silence gap); only video layer remains.
    let t_silence = Ticks::from_millis(1_750).expect("1750ms");
    let f_silence = eval(&reloaded, "comp-av", t_silence).expect("eval 1750ms");
    let silence_audio_count = f_silence
        .layers
        .iter()
        .filter(|l| matches!(l, EvaluatedLayer::Audio(_)))
        .count();
    assert_eq!(silence_audio_count, 0);

    // `eval_audio_plan` includes visible video clip (optional_video_audio = true) plus the 2 unmuted audio clips.
    let plan = eval_audio_plan(&reloaded, "comp-av").expect("eval audio plan");
    assert_eq!(plan.composition_id, "comp-av");
    assert_eq!(plan.duration, two_secs);
    assert!(plan.has_explicit_audio_tracks);
    assert_eq!(plan.spans.len(), 3);
    assert!(plan.spans[0].optional_video_audio);
    assert_eq!(plan.spans[0].clip_id, "clip-video");
    assert!(!plan.spans[1].optional_video_audio);
    assert_eq!(plan.spans[1].clip_id, "clip-audio-1");
    assert!(!plan.spans[2].optional_video_audio);
    assert_eq!(plan.spans[2].clip_id, "clip-audio-2");
}

#[test]
fn adversarial_audio_validation_rejects_overlap_bad_gain_image_media_static_comp_and_nonzero_dims()
{
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, mut project) =
        init_project_in_dir(&tmp.path().join("adv-audio"), "Adv Audio", "2026-12-15T10:00:00Z")
            .expect("init");

    let img_media = import_image_copy(&canonical_dir, &sample_image_fixture(), "media-img", None)
        .expect("import image");
    project.media.insert(img_media.id.clone(), img_media);
    project
        .media
        .insert("media-a1".to_string(), make_audio_smart_media("media-a1"));

    // 1. Audio SmartMedia with non-zero visual dimensions fails validation.
    let bad_audio_media = SmartMedia {
        id: "media-bad-dims".to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::CopiedAsset,
        asset_path: "assets/bad.wav".to_string(),
        sha256: "d".repeat(64),
        size_bytes: 1_024,
        width: 128,
        height: 96,
        duration: None,
    };
    assert!(bad_audio_media.validate().is_err());

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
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
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        },
    );

    let make_valid_clip = |id: &str, start_ms: i64, dur_ms: i64| AudioClip {
        id: id.to_string(),
        name: format!("Clip {id}"),
        media_id: "media-a1".to_string(),
        timeline_in: Ticks::from_millis(start_ms).expect("start"),
        duration: Ticks::from_millis(dur_ms).expect("dur"),
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        gain: 1.0,
        muted: false,
    };

    // 2. Adding audio track to a static composition fails.
    let static_err = project
        .add_audio_track(
            "comp-static",
            AudioTrack {
                id: "track-static".to_string(),
                name: "Bad Static Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![],
            },
        )
        .expect_err("static composition must reject audio track");
    assert!(matches!(static_err, DocError::InvalidField { .. }));

    // 3. Overlapping clips on the same AudioTrack are rejected.
    let overlap_err = project
        .add_audio_track(
            "comp-timed",
            AudioTrack {
                id: "track-overlap".to_string(),
                name: "Overlapping".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![
                    make_valid_clip("c1", 0, 600),
                    make_valid_clip("c2", 400, 400),
                ],
            },
        )
        .expect_err("overlapping clips on same audio track must fail");
    assert!(matches!(overlap_err, DocError::InvalidField { .. }));

    // 4. Non-finite, negative, or > MAX_AUDIO_GAIN values on track or clip are rejected.
    for bad_gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.01, MAX_AUDIO_GAIN + 0.1] {
        let track_gain_err = project.add_audio_track(
            "comp-timed",
            AudioTrack {
                id: "track-bad-gain".to_string(),
                name: "Bad Gain".to_string(),
                gain: bad_gain,
                muted: false,
                clips: vec![],
            },
        );
        assert!(track_gain_err.is_err(), "track gain {bad_gain} must fail");

        let mut clip = make_valid_clip("c-bad-gain", 0, 500);
        clip.gain = bad_gain;
        let clip_gain_err = project.add_audio_track(
            "comp-timed",
            AudioTrack {
                id: "track-bad-clip-gain".to_string(),
                name: "Bad Clip Gain".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![clip],
            },
        );
        assert!(clip_gain_err.is_err(), "clip gain {bad_gain} must fail");
    }

    // 5. AudioClip referencing an Image SmartMedia is rejected.
    let mut img_clip = make_valid_clip("c-img", 0, 500);
    img_clip.media_id = "media-img".to_string();
    assert!(
        project
            .add_audio_track(
                "comp-timed",
                AudioTrack {
                    id: "track-img-ref".to_string(),
                    name: "Image Ref".to_string(),
                    gain: 1.0,
                    muted: false,
                    clips: vec![img_clip],
                },
            )
            .is_err()
    );

    // 6. AudioClip exceeding timeline duration is rejected.
    let oob_clip = make_valid_clip("c-oob", 600, 600);
    assert!(
        project
            .add_audio_track(
                "comp-timed",
                AudioTrack {
                    id: "track-oob".to_string(),
                    name: "OOB".to_string(),
                    gain: 1.0,
                    muted: false,
                    clips: vec![oob_clip],
                },
            )
            .is_err()
    );

    assert!(project.audio_tracks("comp-timed").is_empty());
}
