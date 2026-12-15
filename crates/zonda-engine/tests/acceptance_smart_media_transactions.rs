use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage, SmartMedia, Timeline,
    Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir, sha256_bytes,
};
use zonda_engine::{EngineError, ProjectEngine};
use zonda_proto::{Command, DiffKind, DiffOp, Transaction};
use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks};

fn sample_video_media(id: &str, asset_path: &str, storage: MediaStorage, duration_secs: i64) -> SmartMedia {
    SmartMedia {
        id: id.to_string(),
        kind: MediaKind::Video,
        storage,
        asset_path: asset_path.to_string(),
        sha256: sha256_bytes(b"video-content-v1"),
        size_bytes: 30 * 1024 * 1024,
        width: 1920,
        height: 1080,
        duration: Some(Ticks::new(duration_secs * TICKS_PER_SECOND)),
    }
}

#[test]
fn update_smart_media_transaction_is_atomic_undoable_and_persists_across_reopen() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("smart-media-tx"),
        "Smart Media Tx",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    let original = sample_video_media(
        "media-clip",
        "/mnt/drive-a/footage/clip.mp4",
        MediaStorage::PathReference,
        10,
    );
    project.media.insert(original.id.clone(), original.clone());
    save_project_dir(&project_dir, &project).expect("save");

    let mut engine = ProjectEngine::open(&project_dir).expect("open engine");
    assert_eq!(engine.revision(), 0);

    // 1. Relink to a new absolute path via Command::UpdateSmartMedia.
    let relinked = sample_video_media(
        "media-clip",
        "/mnt/drive-b/relocated/clip.mp4",
        MediaStorage::PathReference,
        10,
    );
    let tx_relink = Transaction::single(
        "Relink missing media `media-clip`",
        Command::UpdateSmartMedia {
            media: relinked.clone(),
        },
    )
    .expect("build relink tx");
    let diff1 = engine
        .commit(tx_relink, "2026-12-15T10:05:00Z")
        .expect("commit relink");
    assert_eq!(diff1.revision, 1);
    assert_eq!(diff1.kind, DiffKind::Commit);
    assert_eq!(
        diff1.ops,
        vec![DiffOp::SmartMediaUpdated {
            old_media: original.clone(),
            new_media: relinked.clone(),
        }]
    );
    assert_eq!(engine.project().media.get("media-clip"), Some(&relinked));

    // 2. Consolidate into project-relative `assets/clip.mp4`.
    let consolidated = sample_video_media(
        "media-clip",
        "assets/clip.mp4",
        MediaStorage::CopiedAsset,
        10,
    );
    let tx_consolidate = Transaction::single(
        "Consolidate media into project",
        Command::UpdateSmartMedia {
            media: consolidated.clone(),
        },
    )
    .expect("build consolidate tx");
    let diff2 = engine
        .commit(tx_consolidate, "2026-12-15T10:06:00Z")
        .expect("commit consolidate");
    assert_eq!(diff2.revision, 2);
    assert_eq!(engine.project().media.get("media-clip"), Some(&consolidated));

    // 3. Reopen from disk and undo/redo deterministically.
    drop(engine);
    let mut reopened = ProjectEngine::open(&project_dir).expect("reopen engine");
    assert_eq!(reopened.revision(), 2);
    assert_eq!(reopened.project().media.get("media-clip"), Some(&consolidated));

    let undo1 = reopened.undo().expect("undo consolidate");
    assert_eq!(undo1.kind, DiffKind::Undo);
    assert_eq!(reopened.project().media.get("media-clip"), Some(&relinked));

    let undo2 = reopened.undo().expect("undo relink");
    assert_eq!(undo2.kind, DiffKind::Undo);
    assert_eq!(reopened.project().media.get("media-clip"), Some(&original));

    let redo1 = reopened.redo().expect("redo relink");
    assert_eq!(redo1.kind, DiffKind::Redo);
    assert_eq!(reopened.project().media.get("media-clip"), Some(&relinked));

    let redo2 = reopened.redo().expect("redo consolidate");
    assert_eq!(redo2.kind, DiffKind::Redo);
    assert_eq!(reopened.project().media.get("media-clip"), Some(&consolidated));
}

#[test]
fn update_smart_media_rejects_unknown_id_kind_change_and_shorter_clip_bounds_atomically() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("smart-media-reject"),
        "Reject Invalid Media Updates",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    let original = sample_video_media(
        "media-video",
        "/mnt/src/clip.mp4",
        MediaStorage::PathReference,
        10,
    );
    project.media.insert(original.id.clone(), original.clone());
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Main Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1920,
                    height: 1080,
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::new(10 * TICKS_PER_SECOND),
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Shot 1".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: Ticks::new(5 * TICKS_PER_SECOND),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    }],
                },
            },
        },
    );
    save_project_dir(&project_dir, &project).expect("save");

    let mut engine = ProjectEngine::open(&project_dir).expect("open");
    let snapshot_before = engine.project().clone();

    // 1. Unknown media id -> NotFound.
    let missing_tx = Transaction::single(
        "Update nonexistent",
        Command::UpdateSmartMedia {
            media: sample_video_media(
                "media-does-not-exist",
                "/mnt/src/other.mp4",
                MediaStorage::PathReference,
                10,
            ),
        },
    )
    .expect("valid proto");
    let err = engine
        .commit(missing_tx, "2026-12-15T10:01:00Z")
        .expect_err("must reject unknown media id");
    assert!(matches!(
        err,
        EngineError::NotFound {
            kind: "smart_media",
            ..
        }
    ));

    // 2. Kind mismatch (Video -> Audio) -> InvalidField.
    let wrong_kind_tx = Transaction::single(
        "Change kind",
        Command::UpdateSmartMedia {
            media: SmartMedia {
                id: "media-video".to_string(),
                kind: MediaKind::Audio,
                storage: MediaStorage::PathReference,
                asset_path: "/mnt/src/clip.wav".to_string(),
                sha256: sha256_bytes(b"audio"),
                size_bytes: 1024,
                width: 0,
                height: 0,
                duration: Some(Ticks::new(10 * TICKS_PER_SECOND)),
            },
        },
    )
    .expect("valid proto");
    assert!(
        engine
            .commit(wrong_kind_tx, "2026-12-15T10:02:00Z")
            .is_err()
    );

    // 3. Relinking to a shorter video (2s) when an active clip references 0..5s must roll back!
    let too_short_tx = Transaction::single(
        "Relink too short",
        Command::UpdateSmartMedia {
            media: sample_video_media(
                "media-video",
                "/mnt/src/short.mp4",
                MediaStorage::PathReference,
                2,
            ),
        },
    )
    .expect("valid proto");
    assert!(
        engine
            .commit(too_short_tx, "2026-12-15T10:03:00Z")
            .is_err()
    );

    // Zero partial mutation and revision unchanged.
    assert_eq!(engine.revision(), 0);
    assert_eq!(engine.project(), &snapshot_before);
}
