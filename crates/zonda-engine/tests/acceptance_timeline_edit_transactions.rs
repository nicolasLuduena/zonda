use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer, MediaKind, MediaStorage,
    PROJECT_FILE_NAME, Page, Project, SmartMedia, Timeline, Track, TrackKind, Transform2D, eval,
    init_project_in_dir, save_project_dir,
};
use zonda_engine::{CommandBus, EngineError, ProjectEngine};
use zonda_proto::{Command, DiffKind, RippleDeleteTarget, Transaction};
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

fn make_video_media(id: &str, duration: Option<Ticks>) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.mp4"),
        sha256: "a".repeat(64),
        size_bytes: 8_192,
        width: 128,
        height: 96,
        duration,
    }
}

fn make_image_media(id: &str) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("assets/{id}.png"),
        sha256: "b".repeat(64),
        size_bytes: 512,
        width: 32,
        height: 32,
        duration: None,
    }
}

fn seed_timed_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "V2 Timeline Edits", "2026-12-15T12:00:00Z")
            .expect("init project");

    let two_secs = Ticks::from_seconds(2).expect("2s");
    let three_secs = Ticks::from_seconds(3).expect("3s");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");

    project
        .media
        .insert("media-v1".to_string(), make_video_media("media-v1", Some(two_secs)));
    project
        .media
        .insert("media-v2".to_string(), make_video_media("media-v2", Some(one_sec)));
    project
        .media
        .insert("media-badge".to_string(), make_image_media("media-badge"));

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(10, 12, 16, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: three_secs,
                    tracks: vec![
                        Track {
                            id: "track-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![
                                Clip {
                                    id: "clip-a".to_string(),
                                    name: "Clip A".to_string(),
                                    media_id: "media-v1".to_string(),
                                    timeline_in: Ticks::ZERO,
                                    duration: one_sec,
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                                Clip {
                                    id: "clip-b".to_string(),
                                    name: "Clip B".to_string(),
                                    media_id: "media-v2".to_string(),
                                    timeline_in: one_sec,
                                    duration: one_sec,
                                    source_in: Ticks::ZERO,
                                    playback_rate: Rational::ONE,
                                    opacity: 1.0,
                                    transform: default_transform(),
                                },
                            ],
                        },
                        Track {
                            id: "track-v2".to_string(),
                            name: "Video 2".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: Vec::new(),
                        },
                        Track {
                            id: "track-ov1".to_string(),
                            name: "Overlay 1".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-ov".to_string(),
                                name: "Badge".to_string(),
                                media_id: "media-badge".to_string(),
                                timeline_in: half_sec,
                                duration: half_sec,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: default_transform(),
                            }],
                        },
                    ],
                },
            },
        },
    );

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Poster".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

fn video_eval_at(project: &Project, t: Ticks) -> Option<(String, Ticks)> {
    let frame = eval(project, "comp-timed", t).expect("eval");
    for layer in frame.layers {
        if let EvaluatedLayer::Video(v) = layer {
            return Some((v.clip_id, v.source_time));
        }
    }
    None
}

#[test]
fn split_clip_preserves_exact_source_continuity_with_zero_dropped_or_duplicated_ticks() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = seed_timed_project(&tmp, "split-continuity");
    let mut engine = ProjectEngine::open(&project_dir).expect("open");

    let split_tick = Ticks::new(352_800_000); // exact frame 15 @ 30fps (500ms)
    let sample_ticks = [
        Ticks::ZERO,
        Ticks::new(23_520_000),
        Ticks::new(352_799_999),
        split_tick,
        Ticks::new(352_800_001),
        Ticks::new(588_000_000),
        Ticks::new(705_599_999),
    ];
    let before_sources: Vec<Ticks> = sample_ticks
        .iter()
        .map(|&t| video_eval_at(engine.project(), t).expect("active before").1)
        .collect();

    let tx = Transaction::single(
        "Split clip-a at 500ms",
        Command::SplitClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            split_at: split_tick,
            new_clip_id: "clip-a-right".to_string(),
            new_clip_name: Some("Clip A Right".to_string()),
        },
    )
    .expect("tx");
    let diff = engine.commit(tx, "2026-12-15T12:01:00Z").expect("commit split");
    assert_eq!(diff.revision, 1);

    let after: Vec<(String, Ticks)> = sample_ticks
        .iter()
        .map(|&t| video_eval_at(engine.project(), t).expect("active after"))
        .collect();

    // Every single tick resolves to the exact same source_time as before the split.
    for (idx, (&t, (&src_before, (clip_after, src_after)))) in sample_ticks
        .iter()
        .zip(before_sources.iter().zip(after.iter()))
        .enumerate()
    {
        assert_eq!(
            *src_after, src_before,
            "source continuity mismatch at sample {idx} (t={t})"
        );
        if t < split_tick {
            assert_eq!(clip_after, "clip-a");
        } else {
            assert_eq!(clip_after, "clip-a-right");
        }
    }
}

#[test]
fn trim_move_and_ripple_delete_compound_transactions_undo_and_redo_to_byte_identical_zonda_json() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = seed_timed_project(&tmp, "compound-undo-redo");
    let json_path = project_dir.join(PROJECT_FILE_NAME);
    let initial_bytes = fs::read(&json_path).expect("read initial zonda.json");

    let mut engine = ProjectEngine::open(&project_dir).expect("open");

    let f10 = Ticks::new(235_200_000); // 10 frames @ 30fps
    let f15 = Ticks::new(352_800_000); // 15 frames @ 30fps
    let f20 = Ticks::new(470_400_000); // 20 frames @ 30fps
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");

    // Tx 1 (compound): Split clip-a at f10, trim clip-a-right to [f15, 1s) starting at source f15,
    // move clip-b to track-v2 at 1.5s, and ripple-delete clip-a on track-v1.
    let tx1 = Transaction::new(
        "Compound timeline edit",
        vec![
            Command::SplitClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-a".to_string(),
                split_at: f10,
                new_clip_id: "clip-a-right".to_string(),
                new_clip_name: None,
            },
            Command::TrimClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-a-right".to_string(),
                timeline_in: f15,
                duration: one_sec.checked_sub(f15).expect("dur"),
                source_in: f15,
            },
            Command::MoveClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-b".to_string(),
                target_track_id: Some("track-v2".to_string()),
                new_timeline_in: two_secs,
            },
            Command::RippleDelete {
                composition_id: "comp-timed".to_string(),
                target: RippleDeleteTarget::Clip {
                    track_id: "track-v1".to_string(),
                    clip_id: "clip-a".to_string(),
                },
            },
        ],
    )
    .expect("tx1");

    let diff1 = engine.commit(tx1, "2026-12-15T12:02:00Z").expect("commit tx1");
    assert_eq!(diff1.kind, DiffKind::Commit);
    assert_eq!(diff1.revision, 1);
    let after_tx1_bytes = fs::read(&json_path).expect("read after tx1");
    assert_ne!(after_tx1_bytes, initial_bytes);

    // After ripple-deleting clip-a (duration f10), clip-a-right shifts left from f15 by f10 -> 5 frames (117_600_000).
    let expected_start = f15.checked_sub(f10).expect("5 frames");
    assert_eq!(
        video_eval_at(engine.project(), expected_start),
        Some(("clip-a-right".to_string(), f15))
    );
    assert_eq!(
        video_eval_at(engine.project(), Ticks::ZERO),
        None,
        "gap before shifted clip-a-right must be empty"
    );

    // Tx 2: Ripple-delete exact gap range [0, expected_start) on track-v1 so clip-a-right snaps to t=0.
    let tx2 = Transaction::single(
        "Close gap via ripple-delete range",
        Command::RippleDelete {
            composition_id: "comp-timed".to_string(),
            target: RippleDeleteTarget::Range {
                track_id: Some("track-v1".to_string()),
                range: TimeRange::new(Ticks::ZERO, expected_start).expect("gap range"),
            },
        },
    )
    .expect("tx2");
    let diff2 = engine.commit(tx2, "2026-12-15T12:03:00Z").expect("commit tx2");
    assert_eq!(diff2.revision, 2);
    let after_tx2_bytes = fs::read(&json_path).expect("read after tx2");

    // Now clip-a-right begins at t=0 with source_in=f15, and at t=f10 resolves source_in=f15+f10=588_000_000.
    assert_eq!(
        video_eval_at(engine.project(), Ticks::ZERO),
        Some(("clip-a-right".to_string(), f15))
    );
    assert_eq!(
        video_eval_at(engine.project(), f10),
        Some(("clip-a-right".to_string(), f15.checked_add(f10).expect("f25")))
    );
    // Clip B moved onto track-v2 at t=2s is untouched by track-v1 ripple delete.
    assert_eq!(
        video_eval_at(engine.project(), two_secs),
        Some(("clip-b".to_string(), Ticks::ZERO))
    );

    // Reopen persisted engine from disk and undo both transactions back to byte-identical initial zonda.json.
    drop(engine);
    let mut reopened = ProjectEngine::open(&project_dir).expect("reopen engine");
    assert_eq!(reopened.revision(), 2);

    let undo2 = reopened.undo().expect("undo tx2");
    assert_eq!(undo2.kind, DiffKind::Undo);
    assert_eq!(fs::read(&json_path).expect("read undo2"), after_tx1_bytes);

    let undo1 = reopened.undo().expect("undo tx1");
    assert_eq!(undo1.kind, DiffKind::Undo);
    assert_eq!(
        fs::read(&json_path).expect("read undo1"),
        initial_bytes,
        "undoing all timeline transactions must restore byte-identical zonda.json"
    );

    // Redo both transactions back to byte-identical post-edit zonda.json.
    let redo1 = reopened.redo().expect("redo tx1");
    assert_eq!(redo1.kind, DiffKind::Redo);
    assert_eq!(fs::read(&json_path).expect("read redo1"), after_tx1_bytes);

    let redo2 = reopened.redo().expect("redo tx2");
    assert_eq!(redo2.kind, DiffKind::Redo);
    assert_eq!(fs::read(&json_path).expect("read redo2"), after_tx2_bytes);

    // Suppress unused variable warning while exercising exact tick arithmetic.
    assert_eq!(f20, f10.checked_mul(2).expect("2*f10"));
}

#[test]
fn invalid_timeline_edits_reject_atomically_with_zero_partial_mutation() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, initial_project) = seed_timed_project(&tmp, "atomic-rejections");
    let json_path = project_dir.join(PROJECT_FILE_NAME);
    let initial_bytes = fs::read(&json_path).expect("initial bytes");

    let mut engine = ProjectEngine::open(&project_dir).expect("open");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let two_secs = Ticks::from_seconds(2).expect("2s");
    let three_secs = Ticks::from_seconds(3).expect("3s");

    // 1. Compound tx where command 1 is valid SplitClip, command 2 overflows media_duration (source bounds overflow).
    let tx_src_overflow = Transaction::new(
        "Atomic rollback on source overflow",
        vec![
            Command::SplitClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-a".to_string(),
                split_at: half_sec,
                new_clip_id: "clip-a-2".to_string(),
                new_clip_name: None,
            },
            Command::TrimClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-b".to_string(),
                timeline_in: one_sec,
                duration: one_sec,
                // media-v2 has duration = 1s; source_in=1 tick => source_out = 1s + 1 > 1s!
                source_in: Ticks::new(1),
            },
        ],
    )
    .expect("tx_src_overflow");
    let err = engine
        .commit(tx_src_overflow, "2026-12-15T12:05:00Z")
        .expect_err("source bounds overflow must fail");
    assert!(
        matches!(err, EngineError::SourceBoundsOutOfRange { .. }),
        "expected SourceBoundsOutOfRange, got {err:?}"
    );
    assert_eq!(engine.revision(), 0);
    assert_eq!(engine.undo_len(), 0);
    assert_eq!(engine.project(), &initial_project);
    assert_eq!(fs::read(&json_path).expect("bytes unchanged"), initial_bytes);

    // 2. Out-of-range split point (at clip start and at clip end).
    for bad_split in [Ticks::ZERO, one_sec, two_secs] {
        let tx = Transaction::single(
            "Bad split point",
            Command::SplitClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-a".to_string(),
                split_at: bad_split,
                new_clip_id: "clip-x".to_string(),
                new_clip_name: None,
            },
        )
        .expect("tx");
        let err = engine
            .commit(tx, "2026-12-15T12:05:01Z")
            .expect_err("out-of-range split must fail");
        assert!(
            matches!(err, EngineError::InvalidTimelineEdit { .. }),
            "expected InvalidTimelineEdit for split_at={bad_split}, got {err:?}"
        );
    }

    // 3. Disallowed overlap on TrimClip and MoveClip.
    let tx_trim_overlap = Transaction::single(
        "Trim overlap",
        Command::TrimClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            timeline_in: Ticks::ZERO,
            duration: one_sec.checked_add(Ticks::new(1)).expect("1s+1"),
            source_in: Ticks::ZERO,
        },
    )
    .expect("tx_trim_overlap");
    let err = engine
        .commit(tx_trim_overlap, "2026-12-15T12:05:02Z")
        .expect_err("trim overlap must fail");
    assert!(
        matches!(err, EngineError::ClipOverlap { .. }),
        "expected ClipOverlap, got {err:?}"
    );

    let tx_move_overlap = Transaction::single(
        "Move overlap",
        Command::MoveClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-b".to_string(),
            target_track_id: None,
            new_timeline_in: half_sec,
        },
    )
    .expect("tx_move_overlap");
    let err = engine
        .commit(tx_move_overlap, "2026-12-15T12:05:03Z")
        .expect_err("move overlap must fail");
    assert!(
        matches!(err, EngineError::ClipOverlap { .. }),
        "expected ClipOverlap, got {err:?}"
    );

    // 4. Incompatible track kind on MoveClip (video -> overlay, overlay -> video).
    let tx_bad_track = Transaction::single(
        "Video onto overlay track",
        Command::MoveClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            target_track_id: Some("track-ov1".to_string()),
            new_timeline_in: Ticks::ZERO,
        },
    )
    .expect("tx_bad_track");
    let err = engine
        .commit(tx_bad_track, "2026-12-15T12:05:04Z")
        .expect_err("video onto overlay track must fail");
    assert!(
        matches!(err, EngineError::IncompatibleTrackKind { .. }),
        "expected IncompatibleTrackKind, got {err:?}"
    );

    // 5. Out-of-bounds MoveClip and RippleDelete range exceeding timeline duration.
    let tx_oob_move = Transaction::single(
        "Move past timeline duration",
        Command::MoveClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            target_track_id: Some("track-v2".to_string()),
            new_timeline_in: three_secs,
        },
    )
    .expect("tx_oob_move");
    assert!(engine.commit(tx_oob_move, "2026-12-15T12:05:05Z").is_err());

    let tx_oob_ripple = Transaction::single(
        "Ripple range past timeline duration",
        Command::RippleDelete {
            composition_id: "comp-timed".to_string(),
            target: RippleDeleteTarget::Range {
                track_id: None,
                range: TimeRange::new(two_secs, three_secs.checked_add(Ticks::new(1)).expect("3s+1"))
                    .expect("range"),
            },
        },
    )
    .expect("tx_oob_ripple");
    assert!(engine.commit(tx_oob_ripple, "2026-12-15T12:05:06Z").is_err());

    // 6. Timeline edit targeting a static composition must be rejected cleanly.
    let tx_static = Transaction::single(
        "Edit static comp as timed",
        Command::MoveClip {
            composition_id: "comp-static".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            target_track_id: None,
            new_timeline_in: Ticks::ZERO,
        },
    )
    .expect("tx_static");
    assert!(engine.commit(tx_static, "2026-12-15T12:05:07Z").is_err());

    // 7. In-memory CommandBus rejects TrimClip on video SmartMedia lacking duration.
    let mut no_dur_proj = initial_project.clone();
    no_dur_proj.media.insert(
        "media-nodur".to_string(),
        make_video_media("media-nodur", None),
    );
    if let Some(Composition {
        body: CompositionKind::Timed { timeline },
        ..
    }) = no_dur_proj.compositions.get_mut("comp-timed")
    {
        timeline.tracks[0].clips[0].media_id = "media-nodur".to_string();
    }
    let mut bus = CommandBus::new(no_dur_proj.clone()).expect("bus");
    let tx_nodur = Transaction::single(
        "Trim video without media duration",
        Command::TrimClip {
            composition_id: "comp-timed".to_string(),
            track_id: "track-v1".to_string(),
            clip_id: "clip-a".to_string(),
            timeline_in: Ticks::ZERO,
            duration: half_sec,
            source_in: Ticks::ZERO,
        },
    )
    .expect("tx_nodur");
    assert!(matches!(
        bus.commit(tx_nodur, "2026-12-15T12:05:08Z"),
        Err(EngineError::SourceBoundsOutOfRange { .. })
    ));
    assert_eq!(bus.project(), &no_dur_proj);

    // Zero partial mutation after all failed commits on disk-backed engine.
    assert_eq!(engine.revision(), 0);
    assert_eq!(engine.undo_len(), 0);
    assert_eq!(engine.project(), &initial_project);
    assert_eq!(fs::read(&json_path).expect("final bytes"), initial_bytes);
}
