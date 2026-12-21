use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage,
    Project, SmartMedia, Timeline, Track, TrackKind, Transform2D,
};
use zonda_proto::{AudioTrackClipsTransition, DiffOp, TrackClipsTransition};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};
use zondad::apply_diff_ops;

fn sample_timed_project() -> Project {
    let mut project = Project::new("Mirror Divergence", "2026-12-15T15:00:00Z").expect("new");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.media.insert(
        "v1".to_string(),
        SmartMedia {
            id: "v1".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/v1.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
            width: 128,
            height: 96,
            duration: Some(one_sec),
        },
    );
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "t1".to_string(),
                        name: "V1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "c1".to_string(),
                            name: "C1".to_string(),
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
    project
}

#[test]
fn mirror_apply_diff_ops_rejects_divergent_timeline_diff_ops() {
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");

    // 1. Divergent ClipTrimmed (wrong old_duration).
    let mut p = sample_timed_project();
    let bad_trim = DiffOp::ClipTrimmed {
        composition_id: "comp".to_string(),
        track_id: "t1".to_string(),
        clip_id: "c1".to_string(),
        old_timeline_in: Ticks::ZERO,
        old_duration: half_sec, // actual is 1s
        old_source_in: Ticks::ZERO,
        new_timeline_in: Ticks::ZERO,
        new_duration: half_sec,
        new_source_in: Ticks::ZERO,
    };
    assert!(apply_diff_ops(&mut p, &[bad_trim]).is_err());

    // 2. Divergent ClipMoved (wrong old_timeline_in).
    let mut p = sample_timed_project();
    let bad_move = DiffOp::ClipMoved {
        composition_id: "comp".to_string(),
        from_track_id: "t1".to_string(),
        from_index: 0,
        to_track_id: "t1".to_string(),
        to_index: 0,
        clip_id: "c1".to_string(),
        old_timeline_in: half_sec, // actual is 0
        new_timeline_in: Ticks::ZERO,
    };
    assert!(apply_diff_ops(&mut p, &[bad_move]).is_err());

    // 3. Divergent TimelineRippleApplied (empty old_clips when track has 1 clip).
    let mut p = sample_timed_project();
    let bad_ripple = DiffOp::TimelineRippleApplied {
        composition_id: "comp".to_string(),
        removed_range: TimeRange::new(Ticks::ZERO, half_sec).expect("range"),
        track_transitions: vec![TrackClipsTransition {
            track_id: "t1".to_string(),
            old_clips: Vec::new(),
            new_clips: Vec::new(),
        }],
        audio_track_transitions: Vec::new(),
        timed_shape_transitions: Vec::new(),
    };
    assert!(apply_diff_ops(&mut p, &[bad_ripple]).is_err());

    // 4. Divergent ClipSplitReverted (missing right clip).
    let mut p = sample_timed_project();
    let bad_revert = DiffOp::ClipSplitReverted {
        composition_id: "comp".to_string(),
        track_id: "t1".to_string(),
        clip_id: "c1".to_string(),
        clip_index: 0,
        left_duration: half_sec,
        restored_duration: one_sec,
        right_clip_id: "c2".to_string(),
    };
    assert!(apply_diff_ops(&mut p, &[bad_revert]).is_err());
}

#[test]
fn mirror_apply_diff_ops_syncs_and_guards_audio_track_ripple_transitions() {
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");

    let mut p = sample_timed_project();
    p.media.insert(
        "a1".to_string(),
        SmartMedia {
            id: "a1".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/a1.wav".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 1024,
            width: 0,
            height: 0,
            duration: Some(one_sec),
        },
    );
    let old_audio_clip = AudioClip {
        id: "ac1".to_string(),
        name: "A1".to_string(),
        media_id: "a1".to_string(),
        timeline_in: half_sec,
        duration: half_sec,
        source_in: half_sec,
        playback_rate: Rational::ONE,
        gain: 1.0,
        muted: false,
    };
    let mut shifted_audio_clip = old_audio_clip.clone();
    shifted_audio_clip.timeline_in = Ticks::ZERO;

    p.audio_tracks.insert(
        "comp".to_string(),
        vec![AudioTrack {
            id: "ta1".to_string(),
            name: "Audio 1".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![old_audio_clip.clone()],
        }],
    );

    let CompositionKind::Timed { timeline } = &p.compositions["comp"].body else {
        panic!("expected timed comp");
    };
    let orig_video_clips = timeline.tracks[0].clips.clone();

    // Divergent audio transition must fail BEFORE mutating the video track.
    let before_json = p.to_json_pretty().expect("before");
    let bad_audio_ripple = DiffOp::TimelineRippleApplied {
        composition_id: "comp".to_string(),
        removed_range: TimeRange::new(Ticks::ZERO, half_sec).expect("range"),
        track_transitions: vec![TrackClipsTransition {
            track_id: "t1".to_string(),
            old_clips: orig_video_clips.clone(),
            new_clips: Vec::new(),
        }],
        audio_track_transitions: vec![AudioTrackClipsTransition {
            track_id: "ta1".to_string(),
            old_clips: Vec::new(), // divergent!
            new_clips: Vec::new(),
        }],
        timed_shape_transitions: Vec::new(),
    };
    assert!(apply_diff_ops(&mut p, &[bad_audio_ripple]).is_err());
    assert_eq!(p.to_json_pretty().expect("unchanged"), before_json);

    // Valid audio + video ripple transition applies cleanly and reverses cleanly.
    let fwd = DiffOp::TimelineRippleApplied {
        composition_id: "comp".to_string(),
        removed_range: TimeRange::new(Ticks::ZERO, half_sec).expect("range"),
        track_transitions: vec![TrackClipsTransition {
            track_id: "t1".to_string(),
            old_clips: orig_video_clips.clone(),
            new_clips: Vec::new(),
        }],
        audio_track_transitions: vec![AudioTrackClipsTransition {
            track_id: "ta1".to_string(),
            old_clips: vec![old_audio_clip.clone()],
            new_clips: vec![shifted_audio_clip.clone()],
        }],
        timed_shape_transitions: Vec::new(),
    };
    apply_diff_ops(&mut p, &[fwd]).expect("apply fwd");
    assert_eq!(p.audio_tracks("comp")[0].clips[0].timeline_in, Ticks::ZERO);

    let inv = DiffOp::TimelineRippleApplied {
        composition_id: "comp".to_string(),
        removed_range: TimeRange::new(Ticks::ZERO, half_sec).expect("range"),
        track_transitions: vec![TrackClipsTransition {
            track_id: "t1".to_string(),
            old_clips: Vec::new(),
            new_clips: orig_video_clips,
        }],
        audio_track_transitions: vec![AudioTrackClipsTransition {
            track_id: "ta1".to_string(),
            old_clips: vec![shifted_audio_clip],
            new_clips: vec![old_audio_clip],
        }],
        timed_shape_transitions: Vec::new(),
    };
    apply_diff_ops(&mut p, &[inv]).expect("apply inv");
    assert_eq!(p.to_json_pretty().expect("restored"), before_json);
}
