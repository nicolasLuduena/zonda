use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, INTERNALS_DIR_NAME, Page, Timeline, Track,
    TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, find_mock_whisper_binary,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{DaemonClient, DaemonConfig, TranscribeMediaRequest, start_daemon};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

#[tokio::test]
async fn whisper_cpp_json_mode_defaults_temp_cleanup_and_request_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("create config");
    fs::create_dir_all(&projects_dir).expect("create projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let (project_dir, mut project) = init_project_in_dir(
        &projects_dir.join("edge-proj"),
        "Edge Whisper",
        "2026-12-15T12:00:00Z",
    )
    .expect("init project");
    let imported = smart_media_import(
        &project_dir,
        &fixture_av_mp4(),
        "media-av",
        ImportOptions::default(),
    )
    .expect("import av");
    project.media.insert("media-av".to_string(), imported);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1280,
                    height: 720,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "v-track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "v-clip".to_string(),
                            name: "Video Clip".to_string(),
                            media_id: "media-av".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 640.0,
                                y: 360.0,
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
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 640,
                    height: 480,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    let _ = save_project_dir(&project_dir, &project).expect("save project");

    // Register a mock tool emitting real `whisper.cpp` `-ojf` JSON.
    let mock_bin = find_mock_whisper_binary().expect("mock whisper bin");
    let tool_manifest = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.whisper-cpp".to_string(),
        name: "Mock whisper.cpp".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::Transcribe,
        binary: mock_bin.to_string_lossy().into_owned(),
        args_template: vec![
            "-f".to_string(),
            "{audio_path}".to_string(),
            "-l".to_string(),
            "{language}".to_string(),
            "--mode".to_string(),
            "whisper-cpp-json".to_string(),
        ],
        timeout_ms: 10_000,
        max_output_bytes: 256 * 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
    };
    let tool_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("whisper-cpp")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(tool_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &tool_path,
        serde_json::to_string_pretty(&tool_manifest).expect("json"),
    )
    .expect("write tool");
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    // 1. Success with auto-generated transcript_id, track_id, track_name, and whisper-cpp-json output.
    let resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-timed".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "en-US".to_string(),
            tool_id: Some("mock.whisper-cpp".to_string()),
            model_path: None,
            transcript_id: None,
            track_id: None,
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("whisper-cpp-json transcription must succeed");
    assert_eq!(resp.clip_count, 3);
    assert_eq!(resp.transcript.language, "en-US");
    assert!(resp.track_id.starts_with("captions-"));

    // Verify temporary WAV cache file was cleaned up after completion.
    let audio_cache_dir = project_dir
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("audio");
    let leftover: Vec<_> = fs::read_dir(&audio_cache_dir)
        .expect("read audio cache dir")
        .filter_map(Result::ok)
        .collect();
    assert!(
        leftover.is_empty(),
        "temporary extracted WAV files must be cleaned up, found: {leftover:?}"
    );

    // 2. Rejects static composition, missing/both media selectors, unknown tool, and traversal.
    let make_req = |comp: &str, media_id: Option<&str>, src: Option<&str>, tool: &str, model: Option<&str>| {
        TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: comp.to_string(),
            media_id: media_id.map(str::to_string),
            source_path: src.map(str::to_string),
            language: "en".to_string(),
            tool_id: Some(tool.to_string()),
            model_path: model.map(str::to_string),
            transcript_id: None,
            track_id: None,
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        }
    };

    assert!(
        client
            .transcribe_media(&make_req("comp-static", Some("media-av"), None, "mock.whisper-cpp", None))
            .await
            .is_err()
    );
    assert!(
        client
            .transcribe_media(&make_req("comp-timed", None, None, "mock.whisper-cpp", None))
            .await
            .is_err()
    );
    assert!(
        client
            .transcribe_media(&make_req(
                "comp-timed",
                Some("media-av"),
                Some("/tmp/foo.wav"),
                "mock.whisper-cpp",
                None
            ))
            .await
            .is_err()
    );
    assert!(
        client
            .transcribe_media(&make_req("comp-timed", Some("media-av"), None, "nonexistent.tool", None))
            .await
            .is_err()
    );
    assert!(
        client
            .transcribe_media(&make_req(
                "comp-timed",
                Some("media-av"),
                None,
                "mock.whisper-cpp",
                Some("../escape.bin")
            ))
            .await
            .is_err()
    );
    assert!(
        client
            .transcribe_media(&make_req(
                "comp-timed",
                None,
                Some("../escape.mp4"),
                "mock.whisper-cpp",
                None
            ))
            .await
            .is_err()
    );

    #[cfg(unix)]
    {
        let symlink_src = tmp.path().join("symlink_source.mp4");
        std::os::unix::fs::symlink(fixture_av_mp4(), &symlink_src).expect("create symlink");
        assert!(
            client
                .transcribe_media(&make_req(
                    "comp-timed",
                    None,
                    Some(&symlink_src.to_string_lossy()),
                    "mock.whisper-cpp",
                    None
                ))
                .await
                .is_err(),
            "symlink source_path must be rejected"
        );
    }

    daemon.shutdown().await.expect("shutdown");
}
