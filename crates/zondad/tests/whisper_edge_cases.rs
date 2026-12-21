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
        backend: None,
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

#[tokio::test]
async fn whisper_output_file_modes_builtin_template_bounds_and_cleanup() {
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
        &projects_dir.join("out-file-proj"),
        "Output File Whisper",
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
    let _ = save_project_dir(&project_dir, &project).expect("save project");

    let mock_bin = find_mock_whisper_binary()
        .expect("mock whisper bin")
        .to_string_lossy()
        .into_owned();

    let register_tool = |folder: &str, manifest: &MediaToolManifest| {
        let tool_path = project_dir
            .join(PLUGINS_DIR_NAME)
            .join(folder)
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
        fs::create_dir_all(tool_path.parent().expect("parent")).expect("mkdir");
        fs::write(
            &tool_path,
            serde_json::to_string_pretty(manifest).expect("serialize tool manifest"),
        )
        .expect("write tool manifest");
    };

    // Tool 1: Exact built-in `zonda.tool.whisper` args_template (`-m ... -of {output_prefix} --output-json-full --split-on-word`).
    let mut builtin_mock = zonda_plugin::builtin_whisper_media_tool_manifest();
    builtin_mock.id = "mock.builtin-whisper-cli".to_string();
    builtin_mock.binary = mock_bin.clone();
    register_tool("builtin-mock", &builtin_mock);

    // Tool 2: Direct `{output_path}` placeholder mode.
    let output_path_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.output-path".to_string(),
        name: "Mock Output Path".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::Transcribe,
        binary: mock_bin.clone(),
        args_template: vec![
            "-f".to_string(),
            "{audio_path}".to_string(),
            "-l".to_string(),
            "{language}".to_string(),
            "--output-path".to_string(),
            "{output_path}".to_string(),
        ],
        timeout_ms: 10_000,
        max_output_bytes: 256 * 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    };
    register_tool("output-path-mock", &output_path_tool);

    // Tool 3: Oversized `-of {output_prefix}` JSON file exceeding `max_output_bytes`.
    let oversized_file_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.oversized-file".to_string(),
        name: "Mock Oversized File".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::Transcribe,
        binary: mock_bin.clone(),
        args_template: vec![
            "-f".to_string(),
            "{audio_path}".to_string(),
            "-l".to_string(),
            "{language}".to_string(),
            "-of".to_string(),
            "{output_prefix}".to_string(),
            "--oversized-bytes".to_string(),
            "32768".to_string(),
        ],
        timeout_ms: 10_000,
        max_output_bytes: 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    };
    register_tool("oversized-file-mock", &oversized_file_tool);

    // Tool 4: Malformed `-of {output_prefix}` JSON file.
    let malformed_file_tool = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "mock.malformed-file".to_string(),
        name: "Mock Malformed File".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::Transcribe,
        binary: mock_bin,
        args_template: vec![
            "-f".to_string(),
            "{audio_path}".to_string(),
            "-l".to_string(),
            "{language}".to_string(),
            "-of".to_string(),
            "{output_prefix}".to_string(),
            "--mode".to_string(),
            "malformed".to_string(),
        ],
        timeout_ms: 10_000,
        max_output_bytes: 65_536,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    };
    register_tool("malformed-file-mock", &malformed_file_tool);

    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    let audio_cache_dir = project_dir
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("audio");
    let assert_cache_clean = |stage: &str| {
        let leftover: Vec<_> = fs::read_dir(&audio_cache_dir)
            .expect("read audio cache dir")
            .filter_map(Result::ok)
            .collect();
        assert!(
            leftover.is_empty(),
            "{stage}: temporary WAV and JSON output files must be cleaned up, found: {leftover:?}"
        );
    };

    // 1. Exact built-in `whisper-cli` args_template (`-l {language_primary} -of {output_prefix} --output-json-full --split-on-word`)
    //    with a regional BCP-47 tag (`es-419`): verifies `-l es` is passed to `whisper-cli` (mock rejects `-l` with `-` under `-ojf`),
    //    BPE subword tokens + zero-duration punctuation are merged from `<output_prefix>.json`, and full `"es-419"` is preserved on the transcript.
    let builtin_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-timed".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "es-419".to_string(),
            tool_id: Some("mock.builtin-whisper-cli".to_string()),
            model_path: Some("/models/ggml-base.bin".to_string()),
            transcript_id: Some("tr-builtin".to_string()),
            track_id: Some("captions-builtin".to_string()),
            track_name: Some("Captions Builtin".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("built-in whisper-cli args_template must succeed for es-419 with -l {language_primary} and -of {output_prefix}");
    assert_eq!(builtin_resp.clip_count, 3);
    assert_eq!(builtin_resp.transcript.language, "es-419");
    let persisted_doc =
        zonda_doc::load_transcript_asset(&project_dir, &builtin_resp.transcript.asset_path)
            .expect("load persisted es-419 transcript asset");
    assert_eq!(persisted_doc.language, "es-419");
    let word_texts: Vec<&str> = persisted_doc.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(word_texts, vec!["Hello,", "Zonda", "captions!"]);
    assert_cache_clean("after built-in -l {language_primary} -of {output_prefix}");

    // 2. Direct `{output_path}` placeholder mode.
    let out_path_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-timed".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "en".to_string(),
            tool_id: Some("mock.output-path".to_string()),
            model_path: None,
            transcript_id: Some("tr-out-path".to_string()),
            track_id: Some("captions-out-path".to_string()),
            track_name: Some("Captions Output Path".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("{output_path} mode must succeed");
    assert_eq!(out_path_resp.clip_count, 4);
    assert_cache_clean("after {output_path}");

    // 3. Oversized output file must fail with 413 / output-limit error AND clean up the temp file.
    let oversized_err = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-timed".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "en".to_string(),
            tool_id: Some("mock.oversized-file".to_string()),
            model_path: None,
            transcript_id: None,
            track_id: None,
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("oversized output file must be rejected");
    let oversized_msg = oversized_err.to_string();
    assert!(
        oversized_msg.contains("413") || oversized_msg.contains("maximum limit"),
        "expected 413/limit error for oversized output file, got: {oversized_msg}"
    );
    assert_cache_clean("after oversized output file");

    // 4. Malformed output file must fail AND clean up the temp file.
    let malformed_err = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-timed".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "en".to_string(),
            tool_id: Some("mock.malformed-file".to_string()),
            model_path: None,
            transcript_id: None,
            track_id: None,
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("malformed output file must be rejected");
    assert!(
        !malformed_err.to_string().is_empty(),
        "malformed output file should return structured error"
    );
    assert_cache_clean("after malformed output file");

    daemon.shutdown().await.expect("shutdown");
}
