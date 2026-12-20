use std::fs;
use std::path::{Path, PathBuf};

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EvaluatedLayer, Timeline, Track, TrackKind,
    Transform2D, eval, init_project_in_dir, load_transcript_asset, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    find_mock_whisper_binary,
};
use zonda_proto::{Command, DiffKind, DiffOp, Transaction, TranscriptCutMode, TranscriptCutSpan};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, RunningDaemon,
    TranscribeMediaRequest, TranscriptCutRequest, start_daemon,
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

fn write_mock_whisper_override(project_dir: &Path) {
    let mock_bin = find_mock_whisper_binary().expect("locate zonda-mock-whisper binary");
    let manifest = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_WHISPER_TOOL_ID.to_string(),
        name: "Mock Whisper STT".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic CI mock Whisper tool".to_string()),
        kind: MediaToolKind::Transcribe,
        binary: mock_bin.to_string_lossy().into_owned(),
        args_template: vec![
            "--audio".to_string(),
            "{audio_path}".to_string(),
            "--language".to_string(),
            "{language}".to_string(),
        ],
        timeout_ms: 10_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    };
    let path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("whisper-mock")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(path.parent().expect("parent")).expect("create manifest dir");
    fs::write(
        path,
        serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
    )
    .expect("write manifest");
}

fn seed_timed_av_project(project_root: &Path) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_root, "Whisper Cut WS", "2026-12-15T12:00:00Z")
            .expect("init project");
    let imported = smart_media_import(
        &canonical_dir,
        &fixture_av_mp4(),
        "media-av",
        ImportOptions::default(),
    )
    .expect("import av mp4");
    project.media.insert("media-av".to_string(), imported);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Main Cut".to_string(),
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
                            media_id: "media-av".to_string(),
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
    let _ = save_project_dir(&canonical_dir, &project).expect("save project");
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

#[tokio::test]
async fn whisper_transcribe_then_transcript_cut_syncs_ws_mirror_and_reverses_via_undo_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let project_dir = seed_timed_av_project(&projects_dir.join("ws-transcript-cut"));
    write_mock_whisper_override(&project_dir);
    let _ = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");

    // 1. Transcribe Spanish (`es-419`) via mock Whisper media tool (7 words across 0..900ms).
    let tr_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            media_id: Some("media-av".to_string()),
            source_path: None,
            language: "es-419".to_string(),
            tool_id: None,
            model_path: None,
            transcript_id: Some("tr-es".to_string()),
            track_id: Some("track-cap-es".to_string()),
            track_name: Some("Captions ES".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("transcribe es");
    assert_eq!(tr_resp.revision, 1);
    assert_eq!(tr_resp.clip_count, 7);

    // Connect live WebSocket mirror at rev 1.
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _hello = ws.next_message().await.expect("ws hello").expect("ok");
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("mirror baseline");
    assert_eq!(mirror.revision(), 1);
    assert_eq!(
        mirror.transcript_doc("tr-es").expect("mirror tr-es").words.len(),
        7
    );

    // Capture a pre-cut Time Travel Snapshot via daemon API to verify restore after TranscriptCut.
    let pre_cut_snap = client
        .create_time_travel_snapshot(&project_dir, "Pre-cut ES checkpoint")
        .await
        .expect("create pre-cut snapshot");

    // 2. Dispatch TranscriptCut via `POST /v1/projects/transcript/cut` deleting words 2..=3 ("acción rápida,", [240ms, 480ms)).
    let cut_resp = client
        .transcript_cut(&TranscriptCutRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-es".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 2,
                end_index: 3,
            }],
            timeline_offset: None,
            label: Some("Cut Spanish words 2..=3".to_string()),
        })
        .await
        .expect("transcript_cut");
    assert_eq!(cut_resp.base_revision, 1);
    assert_eq!(cut_resp.revision, 2);
    assert_eq!(cut_resp.remaining_word_count, 5);
    assert!(matches!(
        cut_resp.diff.ops.first(),
        Some(DiffOp::TranscriptCutApplied { .. })
    ));

    // Mirror applies WS Diff incrementally (no HTTP resync) and updates BOTH Timeline and Transcript views!
    let ws_cut_msg = ws.next_message().await.expect("ws cut").expect("ok");
    let outcome = mirror
        .apply_ws_message(&client, &ws_cut_msg)
        .await
        .expect("apply cut diff");
    assert_eq!(outcome, Some(MirrorSyncOutcome::Applied { revision: 2 }));
    assert_eq!(mirror.revision(), 2);

    let mirror_tr = mirror.transcript_doc("tr-es").expect("mirror tr-es after cut");
    let words: Vec<&str> = mirror_tr.words.iter().map(|w| w.text.as_str()).collect();
    assert_eq!(words, vec!["¡Hola", "niño,", "días", "música", "¿qué?"]);

    let frame_at_240 = eval(mirror.project(), "comp-1", Ticks::from_millis(240).expect("240ms"))
        .expect("eval mirror");
    assert!(frame_at_240.layers.iter().any(|l| matches!(
        l,
        EvaluatedLayer::Video(v) if v.source_time == Ticks::from_millis(480).expect("480ms")
    )));
    assert!(frame_at_240.layers.iter().any(|l| matches!(
        l,
        EvaluatedLayer::Text(t) if t.text == "días"
    )));

    // 3. Invalid word span via `/v1/projects/tx` must reject with HTTP 400 and zero mutation.
    let bad_tx = Transaction::single(
        "Out of bounds cut",
        Command::TranscriptCut {
            composition_id: "comp-1".to_string(),
            transcript_id: "tr-es".to_string(),
            mode: TranscriptCutMode::DeleteSpans,
            spans: vec![TranscriptCutSpan::Words {
                start_index: 4,
                end_index: 5, // only 5 words left (0..=4)!
            }],
            timeline_offset: None,
        },
    )
    .expect("tx");
    assert!(client.dispatch_tx(&project_dir, bad_tx).await.is_err());
    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.revision, 2);
    let doc_resp = client
        .transcript_doc(&project_dir, "tr-es")
        .await
        .expect("fetch bounded transcript doc");
    assert_eq!(
        doc_resp.transcript.expect("tr").words.len(),
        5
    );

    // 4. Single Undo reverts both Timeline and Transcript incrementally over WebSocket!
    let undo_resp = client.undo(&project_dir).await.expect("undo");
    assert_eq!(undo_resp.revision, 3);
    assert_eq!(undo_resp.diff.kind, DiffKind::Undo);
    let ws_undo_msg = ws.next_message().await.expect("ws undo").expect("ok");
    let undo_outcome = mirror
        .apply_ws_message(&client, &ws_undo_msg)
        .await
        .expect("apply undo diff");
    assert_eq!(undo_outcome, Some(MirrorSyncOutcome::Applied { revision: 3 }));
    assert_eq!(
        mirror.transcript_doc("tr-es").expect("mirror tr-es undone").words.len(),
        7
    );
    let disk_tr = load_transcript_asset(&project_dir, &tr_resp.transcript.asset_path)
        .expect("load disk transcript");
    assert_eq!(disk_tr.words.len(), 7);
    assert_eq!(disk_tr.words[2].text, "acción");

    // 4b. Redo the cut, then restore the pre-cut Time Travel Snapshot via daemon and verify WS mirror syncs both Timeline & Transcript!
    let _redo_resp = client.redo(&project_dir).await.expect("redo cut");
    let ws_redo_msg = ws.next_message().await.expect("ws redo").expect("ok");
    let redo_outcome = mirror
        .apply_ws_message(&client, &ws_redo_msg)
        .await
        .expect("apply redo diff");
    assert_eq!(redo_outcome, Some(MirrorSyncOutcome::Applied { revision: 4 }));
    assert_eq!(
        mirror.transcript_doc("tr-es").expect("mirror redone").words.len(),
        5
    );

    let restore_resp = client
        .restore_time_travel_snapshot(&project_dir, &pre_cut_snap.snapshot.snapshot_id)
        .await
        .expect("restore pre-cut snapshot after transcript cut");
    assert_eq!(restore_resp.revision, 5);
    let ws_restore_msg = ws.next_message().await.expect("ws restore").expect("ok");
    let restore_outcome = mirror
        .apply_ws_message(&client, &ws_restore_msg)
        .await
        .expect("apply restore diff");
    assert_eq!(
        restore_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 5 })
    );
    assert_eq!(
        mirror
            .transcript_doc("tr-es")
            .expect("mirror restored tr-es")
            .words
            .len(),
        7
    );
    let restored_disk_tr = load_transcript_asset(&project_dir, &tr_resp.transcript.asset_path)
        .expect("load restored disk transcript");
    assert_eq!(restored_disk_tr.words.len(), 7);
    assert_eq!(restored_disk_tr.words[2].text, "acción");

    // 5. Security: foreign Origin, invalid Host, and missing token must be rejected on `/v1/projects/transcript/cut`.
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let payload = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
        "composition_id": "comp-1",
        "transcript_id": "tr-es",
        "mode": "delete_spans",
        "spans": [{"kind": "words", "start_index": 0, "end_index": 0}]
    })
    .to_string();

    let (status_no_auth, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/projects/transcript/cut",
        &format!("127.0.0.1:{port}"),
        None,
        None,
        &payload,
    )
    .await;
    assert_eq!(status_no_auth, StatusCode::UNAUTHORIZED);

    let (status_bad_origin, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/projects/transcript/cut",
        &format!("127.0.0.1:{port}"),
        Some(&token),
        Some("https://evil.example"),
        &payload,
    )
    .await;
    assert_eq!(status_bad_origin, StatusCode::FORBIDDEN);

    let (status_bad_host, _) = send_raw_http(
        port,
        Method::POST,
        "/v1/projects/transcript/cut",
        "evil.example:80",
        Some(&token),
        None,
        &payload,
    )
    .await;
    assert_eq!(status_bad_host, StatusCode::FORBIDDEN);

    daemon.shutdown().await.expect("shutdown daemon");
}
