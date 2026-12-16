use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    Layer, LayerKind, Page, Project, Timeline, Track, TrackKind, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir, sha256_file,
};
use zonda_media::{ExportJobState, ImportOptions, probe_video, smart_media_import};
use zonda_render::{decode_image_bytes, inspect_pdf_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    DaemonClient, DaemonConfig, DaemonError, ExportJobRecord, ExportStartRequest, WsEventStream,
    WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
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

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status_line = response.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, response)
}

fn assert_path_strictly_inside_exports(canonical_project: &Path, output_path: &str) -> PathBuf {
    let path = PathBuf::from(output_path);
    assert!(
        path.is_absolute(),
        "export output path `{output_path}` must be canonical absolute path"
    );
    assert!(
        path.is_file(),
        "export output file must exist on disk at `{output_path}`"
    );
    let canonical_exports = fs::canonicalize(canonical_project.join(EXPORTS_DIR_NAME))
        .expect("canonicalize <project>/exports");
    let canonical_out = fs::canonicalize(&path).expect("canonicalize output file");
    assert!(
        canonical_out.starts_with(&canonical_exports),
        "output path `{}` escaped `{}`",
        canonical_out.display(),
        canonical_exports.display()
    );
    canonical_out
}

async fn collect_export_job_events_until_terminal(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_job_id: &str,
    timeout: Duration,
) -> Vec<(u64, ExportJobRecord)> {
    let mut collected: Vec<(u64, ExportJobRecord)> = Vec::new();
    let mut last_seq = 0u64;

    loop {
        let msg = tokio::time::timeout(timeout, ws.next_message())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for WS ExportJobEvent for `{expected_job_id}` (collected {} events: {:?})",
                    collected.len(),
                    collected
                        .iter()
                        .map(|(s, j)| (*s, j.progress.state, j.progress.current_frame, j.progress.total_frames))
                        .collect::<Vec<_>>()
                )
            })
            .expect("WS stream closed before terminal ExportJobEvent")
            .expect("WS ExportJobEvent frame must decode cleanly");

        if let WsServerMessage::ExportJobEvent {
            project_dir,
            sequence,
            job,
        } = msg
        {
            if job.job_id != expected_job_id {
                continue;
            }
            assert_eq!(project_dir, expected_project);
            assert_eq!(job.project_dir, expected_project);
            assert!(
                sequence > last_seq,
                "WS ExportJobEvent sequence must be strictly increasing ({sequence} <= {last_seq})"
            );
            last_seq = sequence;
            let done = job.progress.is_terminal();
            collected.push((sequence, job));
            if done {
                return collected;
            }
        }
    }
}

fn build_export_studio_project(
    project_dir: &Path,
    src_video_copy: &Path,
    src_image_copy: &Path,
) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Export Studio", "2026-12-16T00:00:00Z")
            .expect("init export studio project");

    let img_media = import_image_copy(&canonical_dir, src_image_copy, "media-quad", None)
        .expect("import quad image");
    project.media.insert(img_media.id.clone(), img_media);

    let vid_media = smart_media_import(
        &canonical_dir,
        src_video_copy,
        "media-video",
        ImportOptions::default(),
    )
    .expect("import bt709 video");
    let vid_dur = vid_media
        .duration
        .unwrap_or_else(|| Ticks::from_millis(500).expect("500ms"));
    project.media.insert(vid_media.id.clone(), vid_media);

    // 1. Single-page static composition + Deliverable
    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Hero Still".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 30, 64, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Quad Graphic".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 64.0,
                            y: 48.0,
                            scale_x: 2.0,
                            scale_y: 2.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Graphic".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // 2. Two-page static carousel composition + Deliverable
    project.compositions.insert(
        "comp-deck".to_string(),
        Composition {
            id: "comp-deck".to_string(),
            name: "Campaign Deck".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "slide-1".to_string(),
                        name: "Cover".to_string(),
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(24, 34, 72, 255),
                        layers: vec![Layer {
                            id: "layer-s1".to_string(),
                            name: "Cover Quad".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 2.0,
                                scale_y: 2.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "slide-2".to_string(),
                        name: "Detail".to_string(),
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(72, 26, 48, 255),
                        layers: vec![Layer {
                            id: "layer-s2".to_string(),
                            name: "Detail Quad".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 1.5,
                                scale_y: 1.5,
                                rotation_deg: 90.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                ],
            },
        },
    );
    project.deliverables.insert(
        "deliv-deck".to_string(),
        Deliverable {
            id: "deliv-deck".to_string(),
            name: "Carousel Deck".to_string(),
            composition_id: "comp-deck".to_string(),
            format: ExportFormat::Pdf,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // 3. Timed composition + MP4 Deliverable (short 15-frame reel for fast completion)
    let short_dur = Ticks::from_millis(500)
        .expect("500ms")
        .min(vid_dur);
    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Launch Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 14, 20, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: short_dur,
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Main Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "BT709 Quads".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: short_dur,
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
                            id: "track-overlay".to_string(),
                            name: "Badge Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-ov1".to_string(),
                                name: "Quad Overlay".to_string(),
                                media_id: "media-quad".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: short_dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 0.75,
                                transform: Transform2D {
                                    x: 96.0,
                                    y: 32.0,
                                    scale_x: 0.8,
                                    scale_y: 0.8,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                    ],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Launch Reel".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // 4. Longer timed composition (6 seconds @ 30fps = 180 frames, 640x360) for deterministic cancel test
    let long_dur = Ticks::from_seconds(6).expect("6s");
    project.compositions.insert(
        "comp-long".to_string(),
        Composition {
            id: "comp-long".to_string(),
            name: "Long Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 640,
                    height: 360,
                    background: ColorRgba::from_u8(18, 22, 30, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: long_dur,
                    tracks: vec![Track {
                        id: "track-long-ov".to_string(),
                        name: "Overlay".to_string(),
                        kind: TrackKind::Overlay,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-long-ov".to_string(),
                            name: "Quad".to_string(),
                            media_id: "media-quad".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: long_dur,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 320.0,
                                y: 180.0,
                                scale_x: 4.0,
                                scale_y: 4.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-long".to_string(),
        Deliverable {
            id: "deliv-long".to_string(),
            name: "Long Reel".to_string(),
            composition_id: "comp-long".to_string(),
            format: ExportFormat::Mp4,
            width: 640,
            height: 360,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save export studio project");
    (canonical_dir, project)
}

#[tokio::test]
async fn export_jobs_stream_ws_progress_for_static_png_jpg_webp_pdf_and_timed_mp4() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let sources_dir = tmp.path().join("sources");
    fs::create_dir_all(&sources_dir).expect("mkdir sources");

    let src_video = sources_dir.join("bt709_quads.mp4");
    let src_image = sources_dir.join("quad.png");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy mp4 fixture");
    fs::copy(fixture_quad_png(), &src_image).expect("copy png fixture");
    let video_sha_before = sha256_file(&src_video).expect("video sha before");
    let image_sha_before = sha256_file(&src_image).expect("image sha before");

    let (canonical_project_path, _) =
        build_export_studio_project(&tmp.path().join("studio"), &src_video, &src_image);
    let canonical_project = canonical_project_path.to_string_lossy().to_string();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let _ = client
        .open_project(&canonical_project_path, None)
        .await
        .expect("open project in zondad");

    let mut ws = client
        .connect_ws(Some(&canonical_project_path))
        .await
        .expect("connect project WS");
    let hello = ws
        .next_message()
        .await
        .expect("WS Hello")
        .expect("decode Hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // Initially no tracked export jobs for this project.
    let initial_list = client
        .list_exports(&canonical_project_path)
        .await
        .expect("list initial exports");
    assert_eq!(initial_list.project_dir, canonical_project);
    assert!(initial_list.jobs.is_empty());

    // 1. Single-page static PNG export (default output_name -> exports/deliv-hero.png)
    let hero_started = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-hero".to_string(),
            format: Some(ExportFormat::Png),
            output_name: None,
        })
        .await
        .expect("start hero PNG export");
    assert_eq!(hero_started.project_dir, canonical_project);
    assert_eq!(hero_started.job.deliverable_id, "deliv-hero");
    assert_eq!(hero_started.job.format, ExportFormat::Png);

    let hero_events = collect_export_job_events_until_terminal(
        &mut ws,
        &canonical_project,
        &hero_started.job.job_id,
        Duration::from_secs(20),
    )
    .await;
    let hero_final = &hero_events.last().expect("hero final event").1;
    assert_eq!(hero_final.progress.state, ExportJobState::Completed);
    assert_eq!(hero_final.progress.error, None);
    assert_eq!(hero_final.progress.current_frame, 1);
    assert_eq!(hero_final.progress.total_frames, 1);
    assert_eq!(hero_final.output_paths.len(), 1);
    let hero_out = assert_path_strictly_inside_exports(&canonical_project_path, &hero_final.output_paths[0]);
    assert_eq!(
        hero_out.file_name().and_then(|n| n.to_str()),
        Some("deliv-hero.png")
    );
    let hero_decoded =
        decode_image_bytes(&fs::read(&hero_out).expect("read hero png")).expect("decode hero png");
    assert_eq!((hero_decoded.width, hero_decoded.height), (128, 96));

    // 2. Multi-page static PNG, JPG, WebP, and PDF exports
    for (format, name) in [
        (ExportFormat::Png, "deck-png"),
        (ExportFormat::Jpg, "deck-jpg"),
        (ExportFormat::Webp, "deck-webp"),
        (ExportFormat::Pdf, "deck-pdf"),
    ] {
        let started = client
            .start_export(&ExportStartRequest {
                project_dir: canonical_project.clone(),
                deliverable_id: "deliv-deck".to_string(),
                format: Some(format),
                output_name: Some(name.to_string()),
            })
            .await
            .unwrap_or_else(|e| panic!("start multi-page {format:?} export failed: {e}"));
        assert_eq!(started.job.format, format);

        let events = collect_export_job_events_until_terminal(
            &mut ws,
            &canonical_project,
            &started.job.job_id,
            Duration::from_secs(20),
        )
        .await;
        let final_job = &events.last().expect("final event").1;
        assert_eq!(
            final_job.progress.state,
            ExportJobState::Completed,
            "{format:?} export must complete cleanly, got: {:?}",
            final_job.progress
        );
        assert_eq!(final_job.progress.error, None);
        assert_eq!(final_job.progress.total_frames, 2);
        assert_eq!(final_job.progress.current_frame, 2);

        if format == ExportFormat::Pdf {
            assert_eq!(final_job.output_paths.len(), 1);
            let pdf_path = assert_path_strictly_inside_exports(
                &canonical_project_path,
                &final_job.output_paths[0],
            );
            let pdf_bytes = fs::read(&pdf_path).expect("read exported pdf");
            let info = inspect_pdf_bytes(&pdf_bytes).expect("inspect exported multi-page PDF");
            assert_eq!(info.page_count, 2, "exported PDF must contain 2 pages");
        } else {
            assert_eq!(
                final_job.output_paths.len(),
                2,
                "multi-page {format:?} export must emit 2 page files"
            );
            for out_str in &final_job.output_paths {
                let out_path =
                    assert_path_strictly_inside_exports(&canonical_project_path, out_str);
                let decoded = decode_image_bytes(&fs::read(&out_path).expect("read exported image"))
                    .unwrap_or_else(|e| panic!("decode exported {format:?} failed: {e}"));
                assert_eq!((decoded.width, decoded.height), (128, 96));
            }
        }
    }

    // 3. Timed MP4 (H.264/AAC) export -> live frame progress streamed over WS + valid MP4
    let mp4_started = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-reel".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: Some("launch-reel.mp4".to_string()),
        })
        .await
        .expect("start timed MP4 export");
    assert_eq!(mp4_started.job.format, ExportFormat::Mp4);

    let mp4_events = collect_export_job_events_until_terminal(
        &mut ws,
        &canonical_project,
        &mp4_started.job.job_id,
        Duration::from_secs(30),
    )
    .await;
    assert!(
        mp4_events.iter().any(|(_, j)| {
            j.progress.state == ExportJobState::Running
                && j.progress.current_frame > 0
                && j.progress.total_frames > 1
        }),
        "timed MP4 export must stream live Running frame progress over WS, got: {:?}",
        mp4_events
            .iter()
            .map(|(s, j)| (*s, j.progress.clone()))
            .collect::<Vec<_>>()
    );
    let mp4_final = &mp4_events.last().expect("mp4 final event").1;
    assert_eq!(mp4_final.progress.state, ExportJobState::Completed);
    assert_eq!(mp4_final.progress.error, None);
    assert!(mp4_final.progress.total_frames >= 10);
    assert_eq!(mp4_final.progress.current_frame, mp4_final.progress.total_frames);
    assert_eq!(mp4_final.output_paths.len(), 1);
    let mp4_out =
        assert_path_strictly_inside_exports(&canonical_project_path, &mp4_final.output_paths[0]);
    let probed = probe_video(&mp4_out).expect("probe exported MP4");
    assert_eq!((probed.width, probed.height), (128, 96));

    // Verify GET /v1/exports/get & POST /v1/exports/list report all 6 completed tracked jobs.
    let fetched_mp4 = client
        .get_export(&canonical_project_path, &mp4_started.job.job_id)
        .await
        .expect("get completed MP4 job");
    assert_eq!(fetched_mp4.job.progress.state, ExportJobState::Completed);
    assert_eq!(fetched_mp4.job.output_paths, mp4_final.output_paths);

    let listed = client
        .list_exports(&canonical_project_path)
        .await
        .expect("list all exports");
    assert_eq!(listed.jobs.len(), 6);
    assert!(
        listed
            .jobs
            .iter()
            .any(|j| j.job_id == mp4_started.job.job_id && j.progress.state == ExportJobState::Completed)
    );

    // Non-destructive media invariant: original source files untouched.
    assert_eq!(sha256_file(&src_video).expect("video sha after"), video_sha_before);
    assert_eq!(sha256_file(&src_image).expect("image sha after"), image_sha_before);

    ws.close().await.expect("close WS");
    daemon.shutdown().await.expect("shutdown zondad");
}

#[tokio::test]
async fn export_job_cancellation_and_structured_error_handling_stream_over_ws() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let sources_dir = tmp.path().join("sources");
    fs::create_dir_all(&sources_dir).expect("mkdir sources");

    let src_video = sources_dir.join("bt709_quads.mp4");
    let src_image = sources_dir.join("quad.png");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy mp4 fixture");
    fs::copy(fixture_quad_png(), &src_image).expect("copy png fixture");

    let (canonical_project_path, _) =
        build_export_studio_project(&tmp.path().join("cancel-studio"), &src_video, &src_image);
    let canonical_project = canonical_project_path.to_string_lossy().to_string();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let _ = client
        .open_project(&canonical_project_path, None)
        .await
        .expect("open project");

    let mut ws = client
        .connect_ws(Some(&canonical_project_path))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await;

    // 1. Pre-start format / composition mismatch rejections (HTTP 400):
    //    - MP4 on static Deliverable rejected
    let static_as_mp4 = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-hero".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: None,
        })
        .await;
    assert!(
        matches!(static_as_mp4, Err(DaemonError::HttpStatus { status: 400, .. })),
        "requesting MP4 on static Deliverable must return HTTP 400, got: {static_as_mp4:?}"
    );

    //    - PNG on timed Deliverable rejected
    let timed_as_png = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-reel".to_string(),
            format: Some(ExportFormat::Png),
            output_name: None,
        })
        .await;
    assert!(
        matches!(timed_as_png, Err(DaemonError::HttpStatus { status: 400, .. })),
        "requesting PNG on timed Deliverable must return HTTP 400, got: {timed_as_png:?}"
    );

    //    - Unknown deliverable rejected
    let unknown_deliv = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "does-not-exist".to_string(),
            format: Some(ExportFormat::Png),
            output_name: None,
        })
        .await;
    assert!(
        matches!(
            unknown_deliv,
            Err(DaemonError::HttpStatus {
                status: 400 | 404,
                ..
            })
        ),
        "unknown deliverable_id must return HTTP 400/404, got: {unknown_deliv:?}"
    );

    //    - Unknown job_id on get/cancel rejected
    let unknown_job = client
        .get_export(&canonical_project_path, "missing-job-id")
        .await;
    assert!(
        matches!(
            unknown_job,
            Err(DaemonError::HttpStatus {
                status: 400 | 404,
                ..
            })
        ),
        "unknown job_id must return HTTP 400/404, got: {unknown_job:?}"
    );

    // 2. Cancel an active long MP4 Export Job -> streams ExportJobState::Cancelled, leaves no partial file
    let cancel_out_name = "cancelled-long-cut.mp4";
    let long_started = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-long".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: Some(cancel_out_name.to_string()),
        })
        .await
        .expect("start long MP4 export for cancellation");

    // Wait for the first active WS event (Queued or Running), then immediately cancel.
    let first_ev = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let msg = ws
                .next_message()
                .await
                .expect("WS open")
                .expect("decode WS frame");
            if let WsServerMessage::ExportJobEvent { job, .. } = msg
                && job.job_id == long_started.job.job_id
            {
                return job;
            }
        }
    })
    .await
    .expect("receive initial WS ExportJobEvent for long job");

    assert!(
        !first_ev.progress.is_terminal(),
        "expected active Queued/Running job before cancelling, got {:?}",
        first_ev.progress
    );

    let cancel_resp = client
        .cancel_export(&canonical_project_path, &long_started.job.job_id)
        .await
        .expect("cancel active export job");
    assert!(cancel_resp.cancelled, "active export job must accept cancellation");

    let remaining = collect_export_job_events_until_terminal(
        &mut ws,
        &canonical_project,
        &long_started.job.job_id,
        Duration::from_secs(15),
    )
    .await;
    let cancelled_final = &remaining.last().expect("cancelled terminal event").1;
    assert_eq!(cancelled_final.progress.state, ExportJobState::Cancelled);
    assert!(
        cancelled_final.output_paths.is_empty(),
        "cancelled job must not report completed output_paths: {:?}",
        cancelled_final.output_paths
    );

    // Verify no partial or temp output file remains in <project>/exports/
    let cancelled_target = canonical_project_path
        .join(EXPORTS_DIR_NAME)
        .join(cancel_out_name);
    assert!(
        !cancelled_target.exists(),
        "cancelled export must not leave partial file at {}",
        cancelled_target.display()
    );
    if let Ok(entries) = fs::read_dir(canonical_project_path.join(EXPORTS_DIR_NAME)) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.contains(".tmp") && name != cancel_out_name,
                "unexpected leftover temp/partial export artifact `{name}` after cancel"
            );
        }
    }

    // 3. Structured runtime error: delete backing copied image asset so export fails cleanly
    //    with ExportJobState::Failed and non-empty progress.error streamed over WS!
    let copied_quad = canonical_project_path.join("assets").join("a2_sample_quad.png");
    if copied_quad.exists() {
        fs::remove_file(&copied_quad).expect("remove copied quad asset");
    } else {
        // Remove all files inside assets/ referencing the quad image
        for entry in fs::read_dir(canonical_project_path.join("assets")).expect("read assets dir") {
            let entry = entry.expect("asset entry");
            if entry.path().extension().and_then(|e| e.to_str()) == Some("png") {
                fs::remove_file(entry.path()).expect("remove png asset");
            }
        }
    }

    let failing_started = client
        .start_export(&ExportStartRequest {
            project_dir: canonical_project.clone(),
            deliverable_id: "deliv-hero".to_string(),
            format: Some(ExportFormat::Png),
            output_name: Some("should-fail.png".to_string()),
        })
        .await
        .expect("start export with missing backing asset");

    let failed_events = collect_export_job_events_until_terminal(
        &mut ws,
        &canonical_project,
        &failing_started.job.job_id,
        Duration::from_secs(15),
    )
    .await;
    let failed_final = &failed_events.last().expect("failed terminal event").1;
    assert_eq!(failed_final.progress.state, ExportJobState::Failed);
    let err_msg = failed_final
        .progress
        .error
        .as_deref()
        .expect("failed export job must populate structured progress.error");
    assert!(
        !err_msg.trim().is_empty(),
        "failed export job progress.error must be non-empty"
    );
    assert!(failed_final.output_paths.is_empty());
    assert!(
        !canonical_project_path
            .join(EXPORTS_DIR_NAME)
            .join("should-fail.png")
            .exists(),
        "failed export must not leave corrupt output file on disk"
    );

    let fetched_failed = client
        .get_export(&canonical_project_path, &failing_started.job.job_id)
        .await
        .expect("get failed export job");
    assert_eq!(fetched_failed.job.progress.state, ExportJobState::Failed);
    assert_eq!(fetched_failed.job.progress.error.as_deref(), Some(err_msg));

    ws.close().await.expect("close WS");
    daemon.shutdown().await.expect("shutdown zondad");
}

#[tokio::test]
async fn adversarial_export_endpoints_enforce_auth_host_origin_traversal_symlinks_and_strict_json() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");
    let sources_dir = tmp.path().join("sec-sources");
    let outside_dir = tmp.path().join("outside-target");
    fs::create_dir_all(&sources_dir).expect("mkdir sources");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");

    let src_video = sources_dir.join("bt709_quads.mp4");
    let src_image = sources_dir.join("quad.png");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy mp4 fixture");
    fs::copy(fixture_quad_png(), &src_image).expect("copy png fixture");

    let (canonical_project_path, _) =
        build_export_studio_project(&tmp.path().join("sec-studio"), &src_video, &src_image);
    let canonical_project = canonical_project_path.to_string_lossy().to_string();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    let endpoints_with_valid_bodies = [
        (
            "/v1/exports/start",
            format!(
                r#"{{"project_dir":"{canonical_project}","deliverable_id":"deliv-hero","format":"png"}}"#
            ),
        ),
        (
            "/v1/exports/list",
            format!(r#"{{"project_dir":"{canonical_project}"}}"#),
        ),
        (
            "/v1/exports/get",
            format!(r#"{{"project_dir":"{canonical_project}","job_id":"job-1"}}"#),
        ),
        (
            "/v1/exports/cancel",
            format!(r#"{{"project_dir":"{canonical_project}","job_id":"job-1"}}"#),
        ),
    ];

    // 1. Auth (401), foreign Origin (403), and spoofed Host (400/403) across ALL 4 export endpoints
    for (endpoint, body) in &endpoints_with_valid_bodies {
        let len = body.len();

        let (no_auth, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(no_auth, 401, "missing auth on {endpoint} must return 401");

        let (bad_auth, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(bad_auth, 401, "wrong bearer token on {endpoint} must return 401");

        let (bad_origin, origin_resp) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(
            bad_origin, 403,
            "foreign Origin on {endpoint} must return 403"
        );
        assert!(
            !origin_resp.contains(&token),
            "error response on {endpoint} must never echo bearer token"
        );

        let (bad_host, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert!(
            matches!(bad_host, 400 | 403),
            "spoofed Host on {endpoint} must return 400/403, got {bad_host}"
        );
    }

    // 2. Unknown JSON fields rejected (`#[serde(deny_unknown_fields)]`) -> HTTP 400
    let unknown_field_cases = [
        (
            "/v1/exports/start",
            format!(
                r#"{{"project_dir":"{canonical_project}","deliverable_id":"deliv-hero","format":"png","extra":"boom"}}"#
            ),
        ),
        (
            "/v1/exports/list",
            format!(r#"{{"project_dir":"{canonical_project}","extra":"boom"}}"#),
        ),
        (
            "/v1/exports/get",
            format!(r#"{{"project_dir":"{canonical_project}","job_id":"job-1","extra":"boom"}}"#),
        ),
        (
            "/v1/exports/cancel",
            format!(r#"{{"project_dir":"{canonical_project}","job_id":"job-1","extra":"boom"}}"#),
        ),
    ];
    for (endpoint, body) in &unknown_field_cases {
        let len = body.len();
        let (status, resp) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(
            status, 400,
            "unknown JSON field on {endpoint} must return 400, got {status}:\n{resp}"
        );
    }

    // 3. Traversal in `project_dir` rejected with HTTP 400 across all 4 endpoints
    let bad_proj = format!("{}/sub/../escape", tmp.path().display());
    for (endpoint, body) in [
        (
            "/v1/exports/start",
            format!(
                r#"{{"project_dir":"{bad_proj}","deliverable_id":"deliv-hero","format":"png"}}"#
            ),
        ),
        (
            "/v1/exports/list",
            format!(r#"{{"project_dir":"{bad_proj}"}}"#),
        ),
        (
            "/v1/exports/get",
            format!(r#"{{"project_dir":"{bad_proj}","job_id":"job-1"}}"#),
        ),
        (
            "/v1/exports/cancel",
            format!(r#"{{"project_dir":"{bad_proj}","job_id":"job-1"}}"#),
        ),
    ] {
        let len = body.len();
        let (status, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}"
            ),
        );
        assert_eq!(
            status, 400,
            "traversal project_dir on {endpoint} must return 400"
        );
    }

    // 4. Path traversal, absolute path, backslash, and NUL bytes in `output_name` rejected with HTTP 400
    for bad_out in [
        "../escape.png",
        "/etc/passwd",
        "sub/../../escape.png",
        "nested\\escape.png",
        "bad\u{0000}name.png",
        ".hidden.png",
    ] {
        let payload = serde_json::json!({
            "project_dir": canonical_project,
            "deliverable_id": "deliv-hero",
            "format": "png",
            "output_name": bad_out,
        })
        .to_string();
        let len = payload.len();
        let (status, resp) = send_raw_http(
            port,
            &format!(
                "POST /v1/exports/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{payload}"
            ),
        );
        assert_eq!(
            status, 400,
            "traversal/invalid output_name `{bad_out:?}` must return 400, got {status}:\n{resp}"
        );
    }
    assert!(
        !canonical_project_path.join(EXPORTS_DIR_NAME).exists(),
        "rejected traversal output_name must not create <project>/exports/"
    );

    // 5. Symlink escape inside `<project>/exports/` rejected with HTTP 400
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let exports_dir = canonical_project_path.join(EXPORTS_DIR_NAME);
        fs::create_dir_all(&exports_dir).expect("mkdir exports");
        let symlink_sub = exports_dir.join("escape-link");
        symlink(&outside_dir, &symlink_sub).expect("create symlink escape inside exports/");

        let payload = serde_json::json!({
            "project_dir": canonical_project,
            "deliverable_id": "deliv-hero",
            "format": "png",
            "output_name": "escape-link/pwned.png",
        })
        .to_string();
        let len = payload.len();
        let (status, resp) = send_raw_http(
            port,
            &format!(
                "POST /v1/exports/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{payload}"
            ),
        );
        assert_eq!(
            status, 400,
            "symlink escape inside <project>/exports/ must return 400, got {status}:\n{resp}"
        );
        assert!(
            fs::read_dir(&outside_dir)
                .expect("read outside dir")
                .next()
                .is_none(),
            "outside symlink target directory must remain completely empty"
        );
    }

    // 6. Deeply nested JSON rejected cleanly without panicking
    let mut deep_body = String::new();
    for _ in 0..200 {
        deep_body.push('[');
    }
    for _ in 0..200 {
        deep_body.push(']');
    }
    let (deep_status, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/exports/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{deep_body}",
            deep_body.len()
        ),
    );
    assert_eq!(
        deep_status, 400,
        "deeply nested JSON on /v1/exports/start must return 400 without panicking"
    );

    daemon.shutdown().await.expect("shutdown zondad");
}
