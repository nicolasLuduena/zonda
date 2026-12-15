use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    CAPTION_STYLE_EXT_NAMESPACE, CaptionAnimationMode, Clip, ColorRgba, Composition,
    CompositionKind, EvaluatedLayer, Timeline, Track, TrackKind, TranscriptDocument,
    TranscriptWord, Transform2D, eval, init_project_in_dir, save_project_dir,
    save_transcript_asset,
};
use zonda_plugin::{
    CAPTION_STYLE_KARAOKE_ID, CAPTION_STYLE_MANIFEST_FILE_NAME, CAPTION_STYLE_POP_ID,
    CAPTION_STYLE_WORD_HIGHLIGHT_ID, PLUGINS_DIR_NAME, PluginSource, read_applied_caption_styles,
};
use zonda_proto::DiffOp;
use zonda_render::{OffscreenGpu, SceneRenderer};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ApplyCaptionStyleRequest, DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome,
    RunningDaemon, WsServerMessage, start_daemon,
};

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms ticks")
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

fn seed_caption_project(dir: &Path) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Daemon Caption Style Project", "2026-12-15T14:00:00Z")
            .expect("init project");

    let doc = TranscriptDocument {
        schema_version: 1,
        id: "tx-es".to_string(),
        source_media_id: None,
        language: "es".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "¡Hola".to_string(),
                start: ms(0),
                end: ms(450),
                confidence_bps: Some(9_800),
            },
            TranscriptWord {
                index: 1,
                text: "mundo".to_string(),
                start: ms(450),
                end: ms(900),
                confidence_bps: Some(9_800),
            },
            TranscriptWord {
                index: 2,
                text: "áéíóúñ¿¡!".to_string(),
                start: ms(900),
                end: ms(1500),
                confidence_bps: Some(9_800),
            },
        ],
    };
    let asset = save_transcript_asset(&canonical_dir, &doc, None).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset.clone());

    let clips: Vec<Clip> = doc
        .words
        .iter()
        .map(|w| Clip {
            id: format!("cap-{}", w.index),
            name: w.text.clone(),
            media_id: asset.id.clone(),
            timeline_in: w.start,
            duration: w.end.checked_sub(w.start).expect("dur"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D {
                x: 200.0,
                y: 80.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        })
        .collect();

    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 400,
                    height: 160,
                    background: ColorRgba::from_u8(16, 20, 32, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![Track {
                        id: "track-captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips,
                    }],
                },
            },
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    canonical_dir
}

fn override_manifest(plugin_id: &str, preset_id: &str, name: &str, active_hex: &str) -> String {
    serde_json::json!({
        "schema_version": 1,
        "id": plugin_id,
        "name": "Override Captions",
        "version": "1.0.0",
        "caption_styles": [
            {
                "id": preset_id,
                "name": name,
                "style": {
                    "mode": "word_highlight",
                    "font_family": "Liberation Sans",
                    "font_size": 28.0,
                    "font_weight": 700,
                    "active_font_weight": 700,
                    "alignment": "center",
                    "max_words_per_line": 4,
                    "base_color": "#FFFFFF",
                    "active_color": active_hex,
                    "spoken_color": "#FFFFFF",
                    "scale_curve": {
                        "base_scale": 1.0,
                        "peak_scale": 1.12,
                        "settle_scale": 1.06,
                        "peak_at": 0.25,
                        "easing": "ease_out_cubic"
                    },
                    "background_pill": {
                        "scope": "active_word",
                        "color": "#1E293BE0",
                        "padding_x": 8.0,
                        "padding_y": 4.0,
                        "corner_radius": 8.0
                    },
                    "outline": {
                        "color": "#000000",
                        "width_px": 2.0
                    },
                    "shadow": {
                        "color": "#000000B0",
                        "offset_x": 0.0,
                        "offset_y": 2.0,
                        "blur_px": 2.0
                    }
                }
            }
        ]
    })
    .to_string()
}

async fn send_raw_post(
    addr: std::net::SocketAddr,
    path: &str,
    token: Option<&str>,
    origin: Option<&str>,
    body: String,
) -> StatusCode {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .expect("handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HOST, addr.to_string())
        .header(CONTENT_TYPE, "application/json");
    if let Some(tok) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    if let Some(orig) = origin {
        builder = builder.header(ORIGIN, orig);
    }
    let req = builder
        .body(Full::new(Bytes::from(body)))
        .expect("build req");
    let resp = sender.send_request(req).await.expect("send req");
    let status = resp.status();
    let _ = resp.into_body().collect().await;
    status
}

#[tokio::test]
async fn daemon_reloads_caption_style_overrides_applies_via_transaction_syncs_mirror_and_renders() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let project_dir = seed_caption_project(&projects_dir.join("reel-project"));
    let _ = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");

    // 1. Built-in karaoke, word-highlight, and pop caption styles are advertised by GET /v1/plugins.
    let initial = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    for expected in [
        CAPTION_STYLE_KARAOKE_ID,
        CAPTION_STYLE_WORD_HIGHLIGHT_ID,
        CAPTION_STYLE_POP_ID,
    ] {
        assert!(
            initial
                .caption_styles
                .iter()
                .any(|c| c.preset.id == expected && c.source == PluginSource::BuiltIn),
            "expected built-in caption style `{expected}`"
        );
    }

    // 2. Write global override and project-local override, then POST /v1/plugins/reload.
    let global_pack = config_dir.join(PLUGINS_DIR_NAME).join("global-cap");
    fs::create_dir_all(&global_pack).expect("mkdir global");
    fs::write(
        global_pack.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest(
            "global.captions",
            CAPTION_STYLE_WORD_HIGHLIGHT_ID,
            "Global Highlight",
            "#22C55E",
        ),
    )
    .expect("write global override");

    let after_global = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload after global");
    let g_hl = after_global
        .caption_styles
        .iter()
        .find(|c| c.preset.id == CAPTION_STYLE_WORD_HIGHLIGHT_ID)
        .expect("global word-highlight");
    assert_eq!(g_hl.source, PluginSource::Global);
    assert_eq!(g_hl.preset.name, "Global Highlight");

    let proj_pack = project_dir.join(PLUGINS_DIR_NAME).join("proj-cap");
    fs::create_dir_all(&proj_pack).expect("mkdir project pack");
    fs::write(
        proj_pack.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest(
            "project.captions",
            CAPTION_STYLE_WORD_HIGHLIGHT_ID,
            "Project Highlight",
            "#F97316",
        ),
    )
    .expect("write project override");

    let after_proj = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload after project");
    let p_hl = after_proj
        .caption_styles
        .iter()
        .find(|c| c.preset.id == CAPTION_STYLE_WORD_HIGHLIGHT_ID)
        .expect("project word-highlight");
    assert_eq!(p_hl.source, PluginSource::ProjectLocal);
    assert_eq!(p_hl.preset.name, "Project Highlight");

    // 3. Connect live WebSocket DocumentMirror before applying caption style.
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws hello timeout")
        .expect("ws hello ok")
        .expect("ws hello msg");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("sync mirror");

    // 4. Apply overridden `word-highlight` style via POST /v1/plugins/caption-styles/apply.
    let tx_resp = client
        .apply_caption_style(&ApplyCaptionStyleRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: "comp-reel".to_string(),
            track_id: "track-captions".to_string(),
            preset_id: CAPTION_STYLE_WORD_HIGHLIGHT_ID.to_string(),
            clip_ids: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("apply caption style");
    assert!(matches!(
        tx_resp.diff.ops.first(),
        Some(DiffOp::ProjectExtUpdated { namespace, .. }) if namespace == CAPTION_STYLE_EXT_NAMESPACE
    ));

    // Mirror receives the live WS diff and converges immediately.
    let ws_msg = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws timeout")
        .expect("ws ok")
        .expect("ws msg");
    let WsServerMessage::Diff {
        base_revision,
        revision,
        diff,
        ..
    } = ws_msg
    else {
        panic!("expected WsServerMessage::Diff, got {ws_msg:?}");
    };
    let outcome = mirror
        .apply_ws_diff(&client, base_revision, revision, &diff)
        .await
        .expect("apply ws diff");
    assert_eq!(outcome, MirrorSyncOutcome::Applied { revision: tx_resp.revision });

    let ext = read_applied_caption_styles(mirror.project())
        .expect("read ext")
        .expect("ext present");
    let ts = ext
        .track_style("comp-reel", "track-captions")
        .expect("track style");
    assert_eq!(
        ts.track_style.as_ref().map(|s| s.style.active_color),
        Some(ColorRgba::from_u8(249, 115, 22, 255))
    );

    // 5. Evaluate and render two distinct Spanish word timestamps directly from mirror state!
    let f1 = eval(mirror.project(), "comp-reel", ms(200)).expect("eval es word 0");
    let f2 = eval(mirror.project(), "comp-reel", ms(1100)).expect("eval es word 2");
    assert!(matches!(
        f1.layers.first(),
        Some(EvaluatedLayer::Caption(c)) if c.mode == CaptionAnimationMode::WordHighlight && c.active_word_index == Some(0)
    ));
    assert!(matches!(
        f2.layers.first(),
        Some(EvaluatedLayer::Caption(c)) if c.active_word_index == Some(2) && c.words[2].text == "áéíóúñ¿¡!"
    ));

    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let img1 = gpu
        .render_frame_rgba(&mut renderer, &project_dir, &f1)
        .expect("render es t1");
    let img2 = gpu
        .render_frame_rgba(&mut renderer, &project_dir, &f2)
        .expect("render es t2");
    assert_ne!(
        img1.pixels, img2.pixels,
        "rendered frames at distinct word timestamps must differ visually"
    );

    // 6. Single Undo reverts cleanly to unstyled EvaluatedLayer::Text; Redo reapplies!
    let _ = client.undo(&project_dir).await.expect("undo caption style");
    let snap_after_undo = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open after undo");
    let f_undone = eval(&snap_after_undo.project, "comp-reel", ms(200)).expect("eval after undo");
    assert!(matches!(f_undone.layers.first(), Some(EvaluatedLayer::Text(_))));

    let _ = client.redo(&project_dir).await.expect("redo caption style");
    let snap_after_redo = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open after redo");
    let f_redone = eval(&snap_after_redo.project, "comp-reel", ms(200)).expect("eval after redo");
    assert!(matches!(f_redone.layers.first(), Some(EvaluatedLayer::Caption(_))));

    // 7. Adversarial localhost security & error-code checks on /v1/plugins/caption-styles/apply.
    let valid_body = serde_json::to_string(&ApplyCaptionStyleRequest {
        project_dir: project_dir.to_string_lossy().into_owned(),
        composition_id: "comp-reel".to_string(),
        track_id: "track-captions".to_string(),
        preset_id: CAPTION_STYLE_POP_ID.to_string(),
        clip_ids: None,
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    })
    .expect("serialize body");
    let addr = daemon.addr();
    let token = daemon.discovery().token.as_str();

    assert_eq!(
        send_raw_post(addr, "/v1/plugins/caption-styles/apply", None, None, valid_body.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_raw_post(
            addr,
            "/v1/plugins/caption-styles/apply",
            Some(token),
            Some("https://evil.example"),
            valid_body,
        )
        .await,
        StatusCode::FORBIDDEN
    );

    let missing_preset_body = serde_json::to_string(&ApplyCaptionStyleRequest {
        project_dir: project_dir.to_string_lossy().into_owned(),
        composition_id: "comp-reel".to_string(),
        track_id: "track-captions".to_string(),
        preset_id: "no-such-preset".to_string(),
        clip_ids: None,
        config_dir: Some(config_dir.to_string_lossy().into_owned()),
    })
    .expect("serialize missing preset");
    assert_eq!(
        send_raw_post(
            addr,
            "/v1/plugins/caption-styles/apply",
            Some(token),
            None,
            missing_preset_body,
        )
        .await,
        StatusCode::NOT_FOUND
    );

    let traversal_body = serde_json::to_string(&ApplyCaptionStyleRequest {
        project_dir: "../escape".to_string(),
        composition_id: "comp-reel".to_string(),
        track_id: "track-captions".to_string(),
        preset_id: CAPTION_STYLE_POP_ID.to_string(),
        clip_ids: None,
        config_dir: None,
    })
    .expect("serialize traversal");
    assert_eq!(
        send_raw_post(
            addr,
            "/v1/plugins/caption-styles/apply",
            Some(token),
            None,
            traversal_body,
        )
        .await,
        StatusCode::BAD_REQUEST
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
