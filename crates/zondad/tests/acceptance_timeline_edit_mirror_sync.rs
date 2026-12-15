use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage, Project, SmartMedia,
    Timeline, Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_proto::{Command, RippleDeleteTarget, Transaction};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, WsServerMessage, start_daemon,
};

fn seed_timed_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "V2 Mirror Timeline", "2026-12-15T15:00:00Z")
            .expect("init project");

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");

    project.media.insert(
        "media-v1".to_string(),
        SmartMedia {
            id: "media-v1".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/v1.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 4_096,
            width: 128,
            height: 96,
            duration: Some(one_sec),
        },
    );

    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Main Video".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![
                        Track {
                            id: "track-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-main".to_string(),
                                name: "Main Clip".to_string(),
                                media_id: "media-v1".to_string(),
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
                        },
                        Track {
                            id: "track-v2".to_string(),
                            name: "Video 2".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: Vec::new(),
                        },
                    ],
                },
            },
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

#[tokio::test]
async fn zondad_streams_timeline_edit_diffs_and_mirror_tracks_commit_undo_and_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = seed_timed_project(&tmp, "mirror-timeline");

    let handle = start_daemon(DaemonConfig {
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(handle.discovery().clone());
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("baseline mirror");
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");

    // Consume initial Hello frame.
    let hello = timeout(Duration::from_secs(2), ws.next_message())
        .await
        .expect("hello timeout")
        .expect("ws open")
        .expect("valid hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let f10 = Ticks::new(235_200_000);
    let f15 = Ticks::new(352_800_000);
    let one_sec = Ticks::from_seconds(1).expect("1s");

    // Tx 1: Split -> Trim -> Move -> RippleDelete (Clip) -> RippleDelete (Range).
    let tx = Transaction::new(
        "Full timeline edit flow",
        vec![
            Command::SplitClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-main".to_string(),
                split_at: f10,
                new_clip_id: "clip-right".to_string(),
                new_clip_name: Some("Right".to_string()),
            },
            Command::TrimClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                timeline_in: f15,
                duration: one_sec.checked_sub(f15).expect("dur"),
                source_in: f15,
            },
            Command::MoveClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                target_track_id: Some("track-v2".to_string()),
                new_timeline_in: f15,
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
                    track_id: Some("track-v2".to_string()),
                    range: TimeRange::new(Ticks::ZERO, f10).expect("range"),
                },
            },
        ],
    )
    .expect("tx");

    let _ = client.dispatch_tx(&project_dir, tx).await.expect("dispatch");
    let _ = client.undo(&project_dir).await.expect("undo");
    let _ = client.redo(&project_dir).await.expect("redo");

    for expected_rev in [1u64, 2, 3] {
        let msg = timeout(Duration::from_secs(2), ws.next_message())
            .await
            .expect("diff timeout")
            .expect("ws open")
            .expect("valid ws msg");
        let outcome = mirror
            .apply_ws_message(&client, &msg)
            .await
            .expect("apply ws msg")
            .expect("project diff");
        assert_eq!(
            outcome,
            MirrorSyncOutcome::Applied {
                revision: expected_rev
            },
            "timeline diff rev {expected_rev} must apply incrementally without resync"
        );
    }

    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(mirror.revision(), snap.revision);
    assert_eq!(mirror.project().compositions, snap.project.compositions);
    assert_eq!(mirror.project().media, snap.project.media);
    assert_eq!(mirror.project().deliverables, snap.project.deliverables);

    handle.shutdown().await.expect("shutdown");
}
