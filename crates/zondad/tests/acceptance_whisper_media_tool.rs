use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer, TRANSCRIPTS_DIR_NAME, Timeline,
    Track, TrackKind, Transform2D, eval, init_project_in_dir, load_transcript_asset,
    save_project_dir, sha256_file,
};
use zonda_media::{ImportOptions, MediaError, extract_audio_to_wav, smart_media_import};
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginSource,
    find_mock_whisper_binary,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, RunningDaemon,
    TranscribeMediaRequest, start_daemon,
};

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

fn fixture_video_only_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

async fn spawn_test_daemon(tmp: &Path) -> (RunningDaemon, PathBuf, PathBuf) {
    let runtime_dir = tmp.join("runtime");
    let config_dir = tmp.join("config");
    let projects_dir = tmp.join("projects");
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    (daemon, config_dir, projects_dir)
}

fn write_tool_manifest(path: &Path, manifest: &MediaToolManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create tool manifest parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize tool manifest"),
    )
    .expect("write tool manifest");
}

fn mock_whisper_manifest(id: &str, extra_args: &[&str], timeout_ms: u64, max_output_bytes: usize) -> MediaToolManifest {
    let mock_bin = find_mock_whisper_binary().expect("locate zonda-mock-whisper binary");
    let mut args = vec![
        "--audio".to_string(),
        "{audio_path}".to_string(),
        "--language".to_string(),
        "{language}".to_string(),
    ];
    for extra in extra_args {
        args.push((*extra).to_string());
    }
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Mock Whisper STT".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic CI mock Whisper tool".to_string()),
        kind: MediaToolKind::Transcribe,
        binary: mock_bin.to_string_lossy().into_owned(),
        args_template: args,
        timeout_ms,
        max_output_bytes,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    }
}

fn seed_timed_project_with_av_media(
    project_root: &Path,
    source_mp4: &Path,
    comp_id: &str,
    media_id: &str,
) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_root, "Whisper Captions Project", "2026-12-15T12:00:00Z")
            .expect("init project");
    let imported = smart_media_import(&canonical_dir, source_mp4, media_id, ImportOptions::default())
        .expect("import av mp4");
    project.media.insert(media_id.to_string(), imported);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        comp_id.to_string(),
        Composition {
            id: comp_id.to_string(),
            name: "Main Video Timeline".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-video".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Main Clip".to_string(),
                            media_id: media_id.to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 540.0,
                                y: 960.0,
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
    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded timed project");
    canonical_dir
}

async fn send_raw_http(
    port: u16,
    method: Method,
    path: &str,
    host: &str,
    auth: Option<&str>,
    origin: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(orig) = origin {
        builder = builder.header(ORIGIN, orig);
    }
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[test]
fn zonda_media_extracts_audio_wav_read_only_and_rejects_video_only_streams() {
    let tmp = TempDir::new().expect("tempdir");
    let src_mp4 = tmp.path().join("source_av.mp4");
    fs::copy(fixture_av_mp4(), &src_mp4).expect("copy av fixture");

    let sha_before = sha256_file(&src_mp4).expect("sha before");
    let mtime_before = fs::metadata(&src_mp4)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let out_wav = tmp.path().join("extracted.wav");
    let report = extract_audio_to_wav(&src_mp4, &out_wav).expect("extract audio to wav");
    assert_eq!(report.sample_rate, 16_000);
    assert_eq!(report.channels, 1);
    assert!(report.sample_count >= 12_000, "expected ~1s of 16kHz PCM samples");
    assert!(report.duration > Ticks::ZERO);
    let wav_bytes = fs::read(&out_wav).expect("read extracted wav");
    assert!(wav_bytes.len() > 44);
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");

    // Source media must remain strictly immutable.
    assert_eq!(sha256_file(&src_mp4).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&src_mp4)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    // Video-only MP4 must return structured NoAudioStream error.
    let err = extract_audio_to_wav(&fixture_video_only_mp4(), &tmp.path().join("none.wav"))
        .expect_err("video-only MP4 must reject with NoAudioStream");
    assert!(matches!(err, MediaError::NoAudioStream { .. }));
}

#[tokio::test]
async fn whisper_transcription_end_to_end_en_es_and_generic_bcp47_with_undo_redo_and_ws_sync() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let src_mp4 = tmp.path().join("interview.mp4");
    fs::copy(fixture_av_mp4(), &src_mp4).expect("copy av mp4");
    let sha_before = sha256_file(&src_mp4).expect("sha before");
    let mtime_before = fs::metadata(&src_mp4)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let project_dir =
        seed_timed_project_with_av_media(&projects_dir.join("whisper-e2e"), &src_mp4, "comp-1", "media-av");

    // Override built-in `zonda.tool.whisper` via project-local manifest pointing to deterministic mock binary.
    let tool_manifest_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("whisper-mock")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    write_tool_manifest(
        &tool_manifest_path,
        &mock_whisper_manifest(BUILTIN_WHISPER_TOOL_ID, &[], 10_000, 1024 * 1024),
    );

    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");
    let whisper_tool = reloaded
        .media_tools
        .iter()
        .find(|t| t.tool.id == BUILTIN_WHISPER_TOOL_ID)
        .expect("overridden whisper tool must appear in reloaded plugins response");
    assert_eq!(whisper_tool.source, PluginSource::ProjectLocal);

    // Connect live WebSocket mirror to verify atomic diff delivery.
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _hello = ws.next_message().await.expect("ws hello").expect("ok hello");
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("mirror baseline");
    assert_eq!(mirror.revision(), 0);

    // 1. Transcribe English (`en`).
    let en_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "en".to_string(),
            tool_id: None,
            model_path: None,
            transcript_id: Some("tr-en".to_string()),
            track_id: Some("track-cap-en".to_string()),
            track_name: Some("English Captions".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("transcribe en");

    assert_eq!(en_resp.base_revision, 0);
    assert_eq!(en_resp.revision, 1);
    assert_eq!(en_resp.transcript.id, "tr-en");
    assert_eq!(en_resp.transcript.language, "en");
    assert_eq!(en_resp.track_id, "track-cap-en");
    assert!(en_resp.clip_count >= 3);
    assert!(
        en_resp
            .transcript
            .asset_path
            .starts_with(&format!("assets/{TRANSCRIPTS_DIR_NAME}/"))
    );

    // Verify saved transcript JSON on disk under `<project>/assets/transcripts/`.
    let en_transcript_doc =
        load_transcript_asset(&project_dir, &en_resp.transcript.asset_path).expect("load en transcript");
    assert_eq!(en_transcript_doc.language, "en");
    assert_eq!(en_transcript_doc.words.len(), en_resp.clip_count);

    // Mirror receives incremental diff without resync.
    let ws_msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws timeout")
        .expect("ws stream open")
        .expect("ws decode");
    let outcome = mirror
        .apply_ws_message(&client, &ws_msg)
        .await
        .expect("apply ws diff");
    assert_eq!(outcome, Some(MirrorSyncOutcome::Applied { revision: 1 }));
    assert!(mirror.project().transcripts.contains_key("tr-en"));

    // Verify `eval(doc, t)` resolves word-timed caption clip at exact `zonda-time` ticks.
    let first_word = &en_transcript_doc.words[0];
    let frame_at_word0 = eval(mirror.project(), "comp-1", first_word.start).expect("eval at word 0");
    assert!(
        frame_at_word0
            .layers
            .iter()
            .any(|layer| matches!(layer, EvaluatedLayer::Text(t) if t.text == first_word.text && t.language == "en")),
        "expected caption text `{}` at tick {}, got {:?}",
        first_word.text,
        first_word.start,
        frame_at_word0.layers
    );

    // 2. Transcribe Spanish (`es`) including all of `áéíóúñ¿¡`.
    let es_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "es".to_string(),
            tool_id: Some(BUILTIN_WHISPER_TOOL_ID.to_string()),
            model_path: None,
            transcript_id: Some("tr-es".to_string()),
            track_id: Some("track-cap-es".to_string()),
            track_name: Some("Subtítulos (es)".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("transcribe es");
    assert_eq!(es_resp.revision, 2);
    assert_eq!(es_resp.transcript.language, "es");

    let es_doc = load_transcript_asset(&project_dir, &es_resp.transcript.asset_path)
        .expect("load es transcript");
    let es_all_text: String = es_doc.words.iter().map(|w| w.text.as_str()).collect();
    for ch in ['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', '¡'] {
        assert!(
            es_all_text.contains(ch),
            "Spanish transcript must include `{ch}`, got `{es_all_text}`"
        );
    }

    let ws_msg2 = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws timeout 2")
        .expect("ws open 2")
        .expect("ws decode 2");
    assert_eq!(
        mirror
            .apply_ws_message(&client, &ws_msg2)
            .await
            .expect("apply ws diff 2"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );

    // 3. Generic BCP-47 tag (`fr-CA`) — proves zero hardcoded 2-language enum.
    let fr_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "fr-CA".to_string(),
            tool_id: None,
            model_path: None,
            transcript_id: Some("tr-fr".to_string()),
            track_id: Some("track-cap-fr".to_string()),
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("transcribe fr-CA");
    assert_eq!(fr_resp.revision, 3);
    assert_eq!(fr_resp.transcript.language, "fr-CA");

    // 4. Atomic Undo removes `tr-fr` and `track-cap-fr`; Redo restores both deterministically.
    let undo_resp = client.undo(&project_dir).await.expect("undo fr transcription");
    assert_eq!(undo_resp.revision, 4);
    let snap_after_undo = client.snapshot(&project_dir).await.expect("snap after undo");
    assert!(!snap_after_undo.project.transcripts.contains_key("tr-fr"));
    let CompositionKind::Timed { timeline } = &snap_after_undo.project.compositions["comp-1"].body else {
        panic!("expected timed comp");
    };
    assert!(timeline.tracks.iter().all(|t| t.id != "track-cap-fr"));

    let redo_resp = client.redo(&project_dir).await.expect("redo fr transcription");
    assert_eq!(redo_resp.revision, 5);
    let snap_after_redo = client.snapshot(&project_dir).await.expect("snap after redo");
    assert!(snap_after_redo.project.transcripts.contains_key("tr-fr"));
    let CompositionKind::Timed { timeline } = &snap_after_redo.project.compositions["comp-1"].body else {
        panic!("expected timed comp");
    };
    assert!(timeline.tracks.iter().any(|t| t.id == "track-cap-fr" && t.kind == TrackKind::Caption));

    // 5. Source media file remains strictly immutable (SHA-256 and mtime unchanged).
    assert_eq!(sha256_file(&src_mp4).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&src_mp4)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_shell_metacharacters_in_filename_and_language_are_never_executed_by_shell() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let sentinel_name = format!("zonda_p5_pwned_fn_{}", std::process::id());
    let sentinel_lang = tmp.path().join("pwned_lang_sentinel");

    // Filename packed with shell metacharacters (single path segment, no `/`): `;`, `$()`, quotes.
    let hostile_name = format!(
        "clip; touch {sentinel_name}; $(touch {sentinel_name}_sub); 'quoted'.mp4"
    );
    let hostile_dir = tmp.path().join("hostile-media");
    fs::create_dir_all(&hostile_dir).expect("create hostile dir");
    let hostile_mp4 = hostile_dir.join(&hostile_name);
    fs::copy(fixture_av_mp4(), &hostile_mp4).expect("copy hostile mp4");

    let sha_before = sha256_file(&hostile_mp4).expect("sha before");

    let project_dir = seed_timed_project_with_av_media(
        &projects_dir.join("shell-safety"),
        &hostile_mp4,
        "comp-1",
        "media-hostile",
    );

    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("whisper-mock")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest(BUILTIN_WHISPER_TOOL_ID, &[], 10_000, 1024 * 1024),
    );
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    // 1. Transcribing the shell-metacharacter filename succeeds cleanly and NEVER executes shell commands.
    let ok_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: None,
            source_path: Some(hostile_mp4.to_string_lossy().into_owned()),
            language: "es".to_string(),
            tool_id: None,
            model_path: None,
            transcript_id: Some("tr-hostile-name".to_string()),
            track_id: Some("track-hostile-name".to_string()),
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("shell-metacharacter filename must succeed safely via direct argv");
    assert_eq!(ok_resp.revision, 1);
    for candidate in [
        PathBuf::from(&sentinel_name),
        PathBuf::from(format!("{sentinel_name}_sub")),
        project_dir.join(&sentinel_name),
        hostile_dir.join(&sentinel_name),
    ] {
        assert!(
            !candidate.exists(),
            "shell metacharacters in filename MUST NOT be executed by a shell: {}",
            candidate.display()
        );
    }
    assert_eq!(sha256_file(&hostile_mp4).expect("sha after"), sha_before);

    // 2. Shell metacharacters in language tag are rejected with structured error and NEVER executed.
    let hostile_lang = format!("en; touch {}", sentinel_lang.display());
    let err = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: Some("media-hostile".to_string()),
            source_path: None,
            language: hostile_lang,
            tool_id: None,
            model_path: None,
            transcript_id: Some("tr-bad-lang".to_string()),
            track_id: Some("track-bad-lang".to_string()),
            track_name: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("hostile language tag must be rejected");
    assert!(
        err.to_string().contains("400") || err.to_string().to_ascii_lowercase().contains("language"),
        "expected structured validation error for hostile language tag, got: {err}"
    );
    assert!(
        !sentinel_lang.exists(),
        "shell metacharacters in language tag MUST NOT be executed by a shell"
    );

    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.revision, 1, "rejected language tag must not advance revision");

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn rejects_timeout_oversized_malformed_failed_tool_and_security_violations_atomically() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let src_mp4 = tmp.path().join("sample.mp4");
    fs::copy(fixture_av_mp4(), &src_mp4).expect("copy av mp4");
    let project_dir = seed_timed_project_with_av_media(
        &projects_dir.join("failure-modes"),
        &src_mp4,
        "comp-1",
        "media-av",
    );

    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    write_tool_manifest(
        &plugins_dir.join("timeout").join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest("mock.timeout", &["--sleep-ms", "5000"], 150, 65_536),
    );
    write_tool_manifest(
        &plugins_dir.join("oversized").join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest("mock.oversized", &["--oversized-bytes", "32768"], 10_000, 1024),
    );
    write_tool_manifest(
        &plugins_dir.join("malformed").join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest("mock.malformed", &["--mode", "malformed"], 10_000, 65_536),
    );
    write_tool_manifest(
        &plugins_dir.join("fail").join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest("mock.fail", &["--mode", "fail"], 10_000, 65_536),
    );
    write_tool_manifest(
        &plugins_dir.join("ok").join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &mock_whisper_manifest("mock.ok", &[], 10_000, 65_536),
    );

    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload failure-mode tools");

    let base_req = |tool_id: &str, comp_id: &str, tr_id: &str| TranscribeMediaRequest {
        project_dir: project_dir.to_string_lossy().into_owned(),
        composition_id: comp_id.to_string(),
        media_id: Some("media-av".to_string()),
        source_path: None,
        language: "en".to_string(),
        tool_id: Some(tool_id.to_string()),
        model_path: None,
        transcript_id: Some(tr_id.to_string()),
        track_id: Some(format!("track-{tr_id}")),
        track_name: None,
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    };

    // 1. Timeout must fail promptly without hanging for 5000ms.
    let started = Instant::now();
    let timeout_err = client
        .transcribe_media(&base_req("mock.timeout", "comp-1", "tr-timeout"))
        .await
        .expect_err("timed-out tool must fail");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timeout must kill subprocess promptly, took {:?}",
        started.elapsed()
    );
    assert!(
        timeout_err.to_string().to_ascii_lowercase().contains("timed out")
            || timeout_err.to_string().to_ascii_lowercase().contains("timeout"),
        "expected timeout error, got: {timeout_err}"
    );

    // 2. Oversized stdout JSON must be rejected with structured error.
    let big_err = client
        .transcribe_media(&base_req("mock.oversized", "comp-1", "tr-big"))
        .await
        .expect_err("oversized stdout must fail");
    assert!(
        big_err.to_string().to_ascii_lowercase().contains("limit")
            || big_err.to_string().to_ascii_lowercase().contains("exceed")
            || big_err.to_string().contains("413"),
        "expected output-limit error, got: {big_err}"
    );

    // 3. Malformed JSON output must be rejected.
    assert!(
        client
            .transcribe_media(&base_req("mock.malformed", "comp-1", "tr-malformed"))
            .await
            .is_err()
    );

    // 4. Non-zero exit code must be rejected.
    assert!(
        client
            .transcribe_media(&base_req("mock.fail", "comp-1", "tr-fail"))
            .await
            .is_err()
    );

    // 5. Missing composition rolls back cleanly with zero orphan transcript file.
    assert!(
        client
            .transcribe_media(&base_req("mock.ok", "comp-missing", "tr-rollback"))
            .await
            .is_err()
    );
    assert!(
        !project_dir
            .join("assets")
            .join(TRANSCRIPTS_DIR_NAME)
            .join("tr-rollback.json")
            .exists(),
        "failed transcription must not leave orphan transcript files"
    );

    // 6. Localhost security: foreign Origin and missing token rejected on `/v1/plugins/tools/transcribe`.
    let port = daemon.discovery().port;
    let token = &daemon.discovery().token;
    let host = format!("127.0.0.1:{port}");
    let body = serde_json::to_string(&base_req("mock.ok", "comp-1", "tr-sec")).expect("json");

    let (status_no_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/plugins/tools/transcribe",
        &host,
        None,
        None,
        &body,
    )
    .await;
    assert_eq!(status_no_auth, StatusCode::UNAUTHORIZED);

    let (status_foreign_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/plugins/tools/transcribe",
        &host,
        Some(token),
        Some("https://evil.example"),
        &body,
    )
    .await;
    assert_eq!(status_foreign_origin, StatusCode::FORBIDDEN);

    // None of the rejected requests mutated project state.
    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.revision, 0);
    assert!(snap.project.transcripts.is_empty());

    daemon.shutdown().await.expect("shutdown");
}
