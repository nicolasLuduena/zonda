use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable,
    EXPORTS_DIR_NAME, ExportFormat, Layer, LayerKind, Page, Project, Timeline, Track, TrackKind,
    Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_media::{ExportJobState, ImportOptions, probe_audio, probe_video, smart_media_import};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    DaemonClient, DaemonConfig, DaemonError, ExportJobManager, ExportStartRequest, WsServerMessage,
    start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below workspace root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn write_sine_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    freq_hz: f64,
    amplitude: f64,
    duration_secs: f64,
) {
    let num_frames = (f64::from(sample_rate) * duration_secs).round() as usize;
    let total_samples = num_frames * usize::from(channels);
    let data_bytes = (total_samples * 2) as u32;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut f = File::create(path).expect("create wav");
    f.write_all(b"RIFF").expect("riff");
    f.write_all(&(36u32 + data_bytes).to_le_bytes())
        .expect("chunk size");
    f.write_all(b"WAVE").expect("wave");
    f.write_all(b"fmt ").expect("fmt");
    f.write_all(&16u32.to_le_bytes()).expect("fmt len");
    f.write_all(&1u16.to_le_bytes()).expect("pcm format");
    f.write_all(&channels.to_le_bytes()).expect("channels");
    f.write_all(&sample_rate.to_le_bytes()).expect("sample rate");
    f.write_all(&byte_rate.to_le_bytes()).expect("byte rate");
    f.write_all(&block_align.to_le_bytes()).expect("block align");
    f.write_all(&16u16.to_le_bytes()).expect("bits per sample");
    f.write_all(b"data").expect("data");
    f.write_all(&data_bytes.to_le_bytes()).expect("data size");

    let two_pi = 2.0 * std::f64::consts::PI;
    for i in 0..num_frames {
        let t = (i as f64) / f64::from(sample_rate);
        let v = (two_pi * freq_hz * t).sin() * amplitude;
        let sample_i16 = (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        for _ in 0..channels {
            f.write_all(&sample_i16.to_le_bytes()).expect("sample");
        }
    }
    f.sync_all().expect("sync wav");
}

fn build_static_project(project_dir: &Path, page_count: usize) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Edge Cases", "2026-12-16T00:00:00Z")
            .expect("init static project");
    let img_media = import_image_copy(&canonical_dir, &fixture_quad_png(), "media-quad", None)
        .expect("import quad image");
    project.media.insert(img_media.id.clone(), img_media);

    let mut pages = Vec::with_capacity(page_count);
    for idx in 0..page_count {
        pages.push(Page {
            id: format!("page-{}", idx + 1),
            name: format!("Slide {}", idx + 1),
            width: 128,
            height: 96,
            background: ColorRgba::from_u8(20 + (idx as u8 * 15), 32, 64, 255),
            layers: vec![Layer {
                id: format!("layer-quad-{}", idx + 1),
                name: "Quad Layer".to_string(),
                visible: true,
                locked: false,
                opacity: 1.0,
                transform: Transform2D {
                    x: 64.0,
                    y: 48.0,
                    scale_x: 1.5,
                    scale_y: 1.5,
                    rotation_deg: 0.0,
                },
                content: LayerKind::Image {
                    media_id: "media-quad".to_string(),
                },
            }],
        });
    }

    project.compositions.insert(
        "comp-deck".to_string(),
        Composition {
            id: "comp-deck".to_string(),
            name: "Deck".to_string(),
            body: CompositionKind::Static { pages },
        },
    );
    project.deliverables.insert(
        "deliv-deck".to_string(),
        Deliverable {
            id: "deliv-deck".to_string(),
            name: "Deck Export".to_string(),
            composition_id: "comp-deck".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save static project");
    (canonical_dir, project)
}

#[tokio::test]
async fn audio_bearing_timed_mp4_export_and_oversized_frame_rate_audio_oom_guard() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("run");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let proj_dir = projects_dir.join("av-export-edge");

    let (canonical_dir, mut project) =
        init_project_in_dir(&proj_dir, "AV Edge", "2026-12-16T00:00:00Z").expect("init project");

    let src_dir = tmp.path().join("sources");
    fs::create_dir_all(&src_dir).expect("mkdir sources");
    let wav_path = src_dir.join("tone_48k.wav");
    write_sine_wav(&wav_path, 48_000, 2, 440.0, 0.5, 0.5);

    let audio_media =
        smart_media_import(&canonical_dir, &wav_path, "media-tone", ImportOptions::default())
            .expect("import wav");
    project.media.insert(audio_media.id.clone(), audio_media);

    let vid_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-video",
        ImportOptions::default(),
    )
    .expect("import video");
    let vid_dur = vid_media
        .duration
        .unwrap_or_else(|| Ticks::from_millis(500).expect("500ms"));
    project.media.insert(vid_media.id.clone(), vid_media);

    let short_dur = Ticks::from_millis(400).expect("400ms").min(vid_dur);
    project.compositions.insert(
        "comp-av".to_string(),
        Composition {
            id: "comp-av".to_string(),
            name: "AV Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: short_dur,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Clip 1".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: short_dur,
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
    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Audio 1".to_string(),
                muted: false,
                gain: 1.0,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "Tone".to_string(),
                    media_id: "media-tone".to_string(),
                    timeline_in: Ticks::ZERO,
                    source_in: Ticks::ZERO,
                    duration: short_dur,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track comp-av");
    project.deliverables.insert(
        "deliv-av".to_string(),
        Deliverable {
            id: "deliv-av".to_string(),
            name: "AV MP4".to_string(),
            composition_id: "comp-av".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // Untrusted composition with tiny frame rate (1 / 1_000_000 fps) so `frame_tick(1) == 1_000_000s`,
    // which would attempt ~384 GB allocation without the pre-resize MAX_AUDIO_MIX_SAMPLES guard.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-oom".to_string(),
        Composition {
            id: "comp-oom".to_string(),
            name: "Oversized Audio Pad".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::new(1, 1_000_000).expect("valid rational fps"),
                    duration: one_sec,
                    tracks: Vec::new(),
                },
            },
        },
    );
    project
        .add_audio_track(
            "comp-oom",
            AudioTrack {
                id: "track-a-oom".to_string(),
                name: "Audio OOM".to_string(),
                muted: false,
                gain: 1.0,
                clips: vec![AudioClip {
                    id: "clip-a-oom".to_string(),
                    name: "Tone".to_string(),
                    media_id: "media-tone".to_string(),
                    timeline_in: Ticks::ZERO,
                    source_in: Ticks::ZERO,
                    duration: short_dur,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track comp-oom");
    project.deliverables.insert(
        "deliv-oom".to_string(),
        Deliverable {
            id: "deliv-oom".to_string(),
            name: "Oversized Audio Guard".to_string(),
            composition_id: "comp-oom".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save av project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let proj_str = canonical_dir.to_string_lossy().into_owned();

    // 1. Audio-bearing timed MP4 export completes with both H.264 video and AAC audio streams.
    let started_av = client
        .start_export(&ExportStartRequest {
            project_dir: proj_str.clone(),
            deliverable_id: "deliv-av".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: Some("av_reel.mp4".to_string()),
        })
        .await
        .expect("start audio-bearing mp4 export");

    let mut av_job = started_av.job;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !av_job.progress.is_terminal() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for av export"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        av_job = client
            .get_export(&canonical_dir, &av_job.job_id)
            .await
            .expect("poll av export")
            .job;
    }
    assert_eq!(
        av_job.progress.state,
        ExportJobState::Completed,
        "audio-bearing MP4 export must succeed: {:?}",
        av_job.progress
    );
    assert_eq!(av_job.output_paths.len(), 1);
    let mp4_path = PathBuf::from(&av_job.output_paths[0]);
    let vprobe = probe_video(&mp4_path).expect("probe exported video");
    assert_eq!((vprobe.width, vprobe.height), (128, 96));
    let aprobe = probe_audio(&mp4_path).expect("probe exported AAC audio stream");
    assert!(
        aprobe.sample_rate > 0 && aprobe.channels > 0,
        "exported MP4 must contain a valid audio stream: {aprobe:?}"
    );

    // 2. Oversized `frame_rate = 1/1_000_000` with audio clip fails cleanly before allocation.
    let started_oom = client
        .start_export(&ExportStartRequest {
            project_dir: proj_str,
            deliverable_id: "deliv-oom".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: Some("oom_guard.mp4".to_string()),
        })
        .await
        .expect("start oversized-frame-rate job");

    let mut oom_job = started_oom.job;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !oom_job.progress.is_terminal() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for audio OOM guard failure"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        oom_job = client
            .get_export(&canonical_dir, &oom_job.job_id)
            .await
            .expect("poll oom job")
            .job;
    }
    assert_eq!(oom_job.progress.state, ExportJobState::Failed);
    let err_msg = oom_job.progress.error.as_deref().unwrap_or("");
    assert!(
        err_msg.contains("exceeds maximum supported limit"),
        "expected structured audio limit error, got `{err_msg}`"
    );
    assert!(oom_job.output_paths.is_empty());
    assert!(
        !canonical_dir
            .join(EXPORTS_DIR_NAME)
            .join("oom_guard.mp4")
            .exists(),
        "failed audio-limit job must not leave an output MP4"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn export_job_limits_invalid_job_id_terminal_cancel_noop_queued_abort_and_cancel_all() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, project) = build_static_project(&tmp.path().join("proj-limits"), 1);

    let manager = ExportJobManager::new();
    let gpu_mutex = Arc::new(AsyncMutex::new(None));
    let (ws_tx, mut ws_rx) = broadcast::channel(256);

    // Hold the GPU lock so every started job stays strictly `Queued` while we test limits & aborts.
    let gpu_hold = Arc::clone(&gpu_mutex).lock_owned().await;

    // 1. Invalid `job_id` inputs fail cleanly with InvalidExportRequest.
    for bad_id in ["", "   ", "../escape", "sub/job", "sub\\job", "bad\0id"] {
        let get_err = manager
            .get_export(&canonical_dir, bad_id)
            .expect_err("invalid job_id must fail get_export");
        assert!(
            matches!(get_err, DaemonError::InvalidExportRequest { .. }),
            "expected InvalidExportRequest for `{bad_id:?}`, got {get_err:?}"
        );
        let cancel_err = manager
            .cancel_export(&canonical_dir, bad_id, &ws_tx)
            .expect_err("invalid job_id must fail cancel_export");
        assert!(
            matches!(cancel_err, DaemonError::InvalidExportRequest { .. }),
            "expected InvalidExportRequest for `{bad_id:?}`, got {cancel_err:?}"
        );
    }

    // 2. Fill all 8 active job permits; 9th fails with TooManyActiveExports { limit: 8 }.
    let mut job_ids = Vec::new();
    for idx in 0..8 {
        let resp = manager
            .start_export(
                canonical_dir.clone(),
                project.clone(),
                &ExportStartRequest {
                    project_dir: canonical_dir.to_string_lossy().into_owned(),
                    deliverable_id: "deliv-deck".to_string(),
                    format: Some(ExportFormat::Png),
                    output_name: Some(format!("batch_{idx}.png")),
                },
                Arc::clone(&gpu_mutex),
                ws_tx.clone(),
            )
            .expect("within MAX_ACTIVE_EXPORT_JOBS limit");
        assert_eq!(resp.job.progress.state, ExportJobState::Queued);
        job_ids.push(resp.job.job_id);
    }

    let overflow_err = manager
        .start_export(
            canonical_dir.clone(),
            project.clone(),
            &ExportStartRequest {
                project_dir: canonical_dir.to_string_lossy().into_owned(),
                deliverable_id: "deliv-deck".to_string(),
                format: Some(ExportFormat::Png),
                output_name: Some("overflow.png".to_string()),
            },
            Arc::clone(&gpu_mutex),
            ws_tx.clone(),
        )
        .expect_err("9th concurrent job must hit TooManyActiveExports");
    assert!(
        matches!(overflow_err, DaemonError::TooManyActiveExports { limit: 8 }),
        "expected TooManyActiveExports(8), got {overflow_err:?}"
    );

    // 3. Cancel a Queued job -> transitions immediately to Cancelled, aborts task, and frees permit.
    let first_id = job_ids[0].clone();
    let cancel1 = manager
        .cancel_export(&canonical_dir, &first_id, &ws_tx)
        .expect("cancel queued job");
    assert!(cancel1.cancelled);
    assert_eq!(cancel1.job.progress.state, ExportJobState::Cancelled);

    // Cancelling an already-terminal job is an idempotent no-op (`cancelled == false`).
    let cancel_again = manager
        .cancel_export(&canonical_dir, &first_id, &ws_tx)
        .expect("re-cancel terminal job");
    assert!(!cancel_again.cancelled);
    assert_eq!(cancel_again.job.progress.state, ExportJobState::Cancelled);

    // Yield so Tokio drops the aborted task future and returns its semaphore permit.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    // Now a replacement job can acquire the freed permit, while a 9th still fails.
    let replacement = manager
        .start_export(
            canonical_dir.clone(),
            project.clone(),
            &ExportStartRequest {
                project_dir: canonical_dir.to_string_lossy().into_owned(),
                deliverable_id: "deliv-deck".to_string(),
                format: Some(ExportFormat::Png),
                output_name: Some("replacement.png".to_string()),
            },
            Arc::clone(&gpu_mutex),
            ws_tx.clone(),
        )
        .expect("aborted queued job must release semaphore permit");
    assert_eq!(replacement.job.progress.state, ExportJobState::Queued);

    let still_full = manager
        .start_export(
            canonical_dir.clone(),
            project.clone(),
            &ExportStartRequest {
                project_dir: canonical_dir.to_string_lossy().into_owned(),
                deliverable_id: "deliv-deck".to_string(),
                format: Some(ExportFormat::Png),
                output_name: Some("still_full.png".to_string()),
            },
            Arc::clone(&gpu_mutex),
            ws_tx.clone(),
        )
        .expect_err("limit must remain strictly enforced after replacement");
    assert!(matches!(
        still_full,
        DaemonError::TooManyActiveExports { limit: 8 }
    ));

    // 4. Verify WS sequence numbers emitted under the store mutex are strictly monotonic.
    let mut last_seq = 0u64;
    while let Ok(msg) = ws_rx.try_recv() {
        if let WsServerMessage::ExportJobEvent { sequence, .. } = msg {
            assert!(
                sequence > last_seq,
                "WS ExportJobEvent sequence must be strictly increasing ({sequence} <= {last_seq})"
            );
            last_seq = sequence;
        }
    }
    assert!(last_seq >= 10, "expected >= 10 monotonic WS events");

    // 5. `cancel_all()` cancels every remaining queued/active job on daemon shutdown.
    manager.cancel_all();
    let listed = manager.list_exports(&canonical_dir);
    assert_eq!(listed.jobs.len(), 9);
    for job in &listed.jobs {
        assert_eq!(
            job.progress.state,
            ExportJobState::Cancelled,
            "cancel_all must mark `{}` Cancelled",
            job.job_id
        );
    }

    drop(gpu_hold);
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        !canonical_dir.join(EXPORTS_DIR_NAME).exists(),
        "aborted/cancelled queued jobs must never touch exports/"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_project_exports_directory_rejected_in_zondad() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("run");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_dir, _project) = build_static_project(&projects_dir.join("symlink-proj"), 1);

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let proj_str = canonical_dir.to_string_lossy().into_owned();

    let zonda_json_before =
        fs::read_to_string(canonical_dir.join("zonda.json")).expect("read zonda.json before");

    // Intra-project symlink `<project>/exports -> .` attempting to overwrite `zonda.json`.
    let exports_link = canonical_dir.join(EXPORTS_DIR_NAME);
    symlink(&canonical_dir, &exports_link).expect("create exports -> . symlink");

    let err = client
        .start_export(&ExportStartRequest {
            project_dir: proj_str.clone(),
            deliverable_id: "deliv-deck".to_string(),
            format: Some(ExportFormat::Png),
            output_name: Some("zonda.json".to_string()),
        })
        .await
        .expect_err("symlinked <project>/exports -> . must be rejected");
    assert!(
        matches!(err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 rejecting symlinked exports/, got {err:?}"
    );
    let zonda_json_after =
        fs::read_to_string(canonical_dir.join("zonda.json")).expect("read zonda.json after");
    assert_eq!(
        zonda_json_before, zonda_json_after,
        "zonda.json must remain untouched"
    );

    // Intra-project symlink `<project>/exports -> assets` must also be rejected.
    fs::remove_file(&exports_link).expect("remove first symlink");
    symlink(canonical_dir.join("assets"), &exports_link)
        .expect("create exports -> assets symlink");
    let err_assets = client
        .start_export(&ExportStartRequest {
            project_dir: proj_str,
            deliverable_id: "deliv-deck".to_string(),
            format: Some(ExportFormat::Png),
            output_name: Some("overwrite.png".to_string()),
        })
        .await
        .expect_err("symlinked <project>/exports -> assets must be rejected");
    assert!(
        matches!(err_assets, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 rejecting exports -> assets symlink, got {err_assets:?}"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
