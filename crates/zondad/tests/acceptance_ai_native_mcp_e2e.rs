//! Frozen acceptance tests for Issue #114 (end-to-end AI-native MCP workflow):
//! - Full scripted mock ACP turn with a session-scoped MCP token exercises inspect_project ->
//!   list_plugins -> describe_commands -> apply_brand_kit + apply_platform_preset ->
//!   dispatch_transaction (text/image layers, video clip, audio track/clip, Copy Docs) ->
//!   apply_shader_filter -> apply_caption_style -> render_frame -> export_start/export_status ->
//!   undo/redo -> create_snapshot/list_snapshots/restore_snapshot.
//! - Persisted `zonda.json` + Copy Docs, live WS Diff + ExportJobEvent broadcasts, mirror parity,
//!   exact pre-turn/post-turn snapshots, and untouched source media SHA-256.
//! - Adversarial checks: foreign Origin, invalid Host, cross-project session token rejection,
//!   path traversal on MCP media/export/copy-doc operations, float/negative ticks, locked layers.
//! - Bundled Starter Skills in `en` and `es` document the expanded AI-native toolkit.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_APPLY_BRAND_KIT, MCP_TOOL_APPLY_CAPTION_STYLE,
    MCP_TOOL_APPLY_PLATFORM_PRESET, MCP_TOOL_APPLY_SHADER_FILTER, MCP_TOOL_CREATE_SNAPSHOT,
    MCP_TOOL_DESCRIBE_COMMANDS, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_EXPORT_START,
    MCP_TOOL_EXPORT_STATUS, MCP_TOOL_IMPORT_MEDIA, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_LIST_PLUGINS, MCP_TOOL_LIST_SNAPSHOTS, MCP_TOOL_REDO,
    MCP_TOOL_RENDER_FRAME, MCP_TOOL_RESTORE_SNAPSHOT, MCP_TOOL_UNDO, McpServerConfig, McpTransport,
    StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable,
    EXPORTS_DIR_NAME, ExportFormat, Layer, LayerKind, MediaKind, MediaStorage, Page, SmartMedia,
    TextAlignment, TextStyle, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, init_project_in_dir, load_project_dir, read_copy_doc, save_project_dir,
    save_transcript_asset, sha256_file, write_copy_doc_atomic,
};
use zonda_engine::SnapshotKind;
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    BUILTIN_BRAND_KIT_STUDIO_ID, BUILTIN_STARTER_SKILL_IDS, CAPTION_STYLE_WORD_HIGHLIGHT_ID,
    PRESET_ID_9_16, SHADER_FILTER_COLOR_GRADE_ID, builtin_starter_skills, read_applied_brand_kit,
    read_applied_caption_styles, read_applied_platform_preset,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, DocumentMirror,
    MirrorSyncOutcome, WsEventStream, WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(repo_root())
            .status()
            .expect("build zonda-mock-acp binary");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
    })
    .clone()
}

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .expect("read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    (status, head.to_string(), body.to_string())
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, response_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&response_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {response_body}")
    });
    (status, parsed)
}

fn mcp_call(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let id = NEXT_MCP_ID.fetch_add(1, Ordering::Relaxed);
    let (status, response) = post_mcp_json(
        port,
        token,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    );
    assert_eq!(status, 200, "MCP call `{name}` HTTP status must be 200");
    response
}

fn mcp_ok(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let response = mcp_call(port, token, name, arguments);
    assert!(
        response.get("error").is_none(),
        "MCP call `{name}` returned JSON-RPC error: {response}"
    );
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("MCP call `{name}` missing result: {response}"));
    assert_eq!(
        result.get("isError").and_then(Value::as_bool),
        Some(false),
        "MCP call `{name}` returned tool error: {result}"
    );
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("MCP call `{name}` missing structuredContent: {result}"))
}

fn assert_mcp_rejected(port: u16, token: &str, name: &str, arguments: Value, what: &str) {
    let response = mcp_call(port, token, name, arguments);
    let rejected = response.get("error").is_some()
        || response
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        rejected,
        "{what} must be rejected by MCP tool `{name}`, got: {response}"
    );
}

fn transform(x: f32, y: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    }
}

fn text_style(font_size: f32) -> TextStyle {
    TextStyle {
        font_family: "sans-serif".to_string(),
        font_size,
        font_weight: 700,
        color: ColorRgba::from_u8(248, 250, 252, 255),
        alignment: TextAlignment::Center,
        max_width: Some(140.0),
    }
}

fn seed_e2e_project(tmp: &TempDir, source_img: &Path, source_video: &Path) -> PathBuf {
    let (canonical_dir, mut project) = init_project_in_dir(
        &tmp.path().join("e2e-project"),
        "AI Native MCP E2E",
        "2026-12-19T10:00:00Z",
    )
    .expect("init project");

    let img_media = zonda_doc::import_image_copy(&canonical_dir, source_img, "media-image", None)
        .expect("import media-image");
    project.media.insert("media-image".to_string(), img_media);
    let vid_media = smart_media_import(
        &canonical_dir,
        source_video,
        "media-video",
        ImportOptions::default(),
    )
    .expect("import media-video");
    project.media.insert("media-video".to_string(), vid_media);

    let doc = TranscriptDocument {
        schema_version: 1,
        id: "tr-e2e".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Hello".to_string(),
                start: Ticks::ZERO,
                end: Ticks::from_millis(200).expect("200ms"),
                confidence_bps: Some(9_900),
            },
            TranscriptWord {
                index: 1,
                text: "Zonda".to_string(),
                start: Ticks::from_millis(200).expect("200ms"),
                end: Ticks::from_millis(400).expect("400ms"),
                confidence_bps: Some(9_800),
            },
        ],
    };
    let asset = save_transcript_asset(&canonical_dir, &doc, None).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset.clone());

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 160,
                    height: 120,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    layers: vec![
                        Layer {
                            id: "layer-headline".to_string(),
                            name: "Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: transform(80.0, 60.0),
                            content: LayerKind::Text {
                                text: "Initial Headline".to_string(),
                                language: "en".to_string(),
                                style: text_style(24.0),
                            },
                        },
                        Layer {
                            id: "layer-hero".to_string(),
                            name: "Hero Image".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: transform(40.0, 40.0),
                            content: LayerKind::Image {
                                media_id: "media-image".to_string(),
                            },
                        },
                    ],
                }],
            },
        },
    );
    let caption_clips: Vec<Clip> = doc
        .words
        .iter()
        .map(|word| Clip {
            id: format!("cap-{}", word.index),
            name: word.text.clone(),
            media_id: asset.id.clone(),
            timeline_in: word.start,
            duration: word.end.checked_sub(word.start).expect("duration"),
            source_in: word.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: transform(80.0, 100.0),
        })
        .collect();

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 160,
                    height: 120,
                    background: ColorRgba::from_u8(8, 10, 14, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(3).expect("3s"),
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-video-main".to_string(),
                                name: "Video Main".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: Ticks::from_millis(500).expect("500ms"),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: transform(80.0, 60.0),
                            }],
                        },
                        Track {
                            id: "track-captions".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: caption_clips,
                        },
                    ],
                },
            },
        },
    );

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Static PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 120,
            copy_docs: vec![CopyDoc {
                id: "copy-caption".to_string(),
                title: "Caption".to_string(),
                path: "docs/caption.md".to_string(),
                language: Some("en".to_string()),
            }],
        },
    );
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Timed MP4".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 160,
            height: 120,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    write_copy_doc_atomic(
        &canonical_dir,
        "docs/caption.md",
        "# Caption\n\nInitial caption before AI turn.\n",
    )
    .expect("write initial caption doc");
    canonical_dir
}

fn build_e2e_transaction() -> Transaction {
    Transaction::new(
        "AI native scripted multi-edit",
        vec![
            Command::UpdateLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-headline".to_string(),
                name: Some("AI Headline".to_string()),
                opacity: Some(0.9),
                transform: Some(Transform2D {
                    x: 84.0,
                    y: 56.0,
                    scale_x: 1.1,
                    scale_y: 1.1,
                    rotation_deg: 0.0,
                }),
                content: Some(LayerKind::Text {
                    text: "AI Edited Headline".to_string(),
                    language: "en".to_string(),
                    style: text_style(28.0),
                }),
            },
            Command::UpdateLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-hero".to_string(),
                name: Some("AI Hero".to_string()),
                opacity: Some(0.8),
                transform: Some(Transform2D {
                    x: 48.0,
                    y: 44.0,
                    scale_x: 1.5,
                    scale_y: 1.5,
                    rotation_deg: 0.0,
                }),
                content: None,
            },
            Command::AddClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-video".to_string(),
                clip: Clip {
                    id: "clip-added".to_string(),
                    name: "Added Clip".to_string(),
                    media_id: "media-video".to_string(),
                    timeline_in: Ticks::from_seconds(1).expect("1s"),
                    duration: Ticks::from_millis(500).expect("500ms"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    opacity: 1.0,
                    transform: transform(80.0, 60.0),
                },
            },
            Command::UpdateClip {
                composition_id: "comp-timed".to_string(),
                track_id: "track-video".to_string(),
                clip_id: "clip-added".to_string(),
                name: Some("Added Clip Updated".to_string()),
                media_id: None,
                timeline_in: None,
                duration: Some(Ticks::from_millis(400).expect("400ms")),
                source_in: Some(Ticks::from_millis(100).expect("100ms")),
                playback_rate: Some(Rational::ONE),
                opacity: Some(0.75),
                transform: Some(transform(90.0, 70.0)),
            },
            Command::AddAudioTrack {
                composition_id: "comp-timed".to_string(),
                track: AudioTrack {
                    id: "audio-added".to_string(),
                    name: "AI Audio".to_string(),
                    gain: 0.8,
                    muted: false,
                    clips: Vec::new(),
                },
                index: None,
            },
            Command::UpdateAudioTrack {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-added".to_string(),
                name: Some("AI Audio Mix".to_string()),
                gain: Some(1.2),
                muted: Some(false),
            },
            Command::AddAudioClip {
                composition_id: "comp-timed".to_string(),
                track_id: "audio-added".to_string(),
                clip: AudioClip {
                    id: "audio-added-clip".to_string(),
                    name: "AI Audio Clip".to_string(),
                    media_id: "media-video".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::from_millis(500).expect("500ms"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                },
            },
            Command::UpdateCopyDoc {
                deliverable_id: "deliv-static".to_string(),
                copy_doc_id: "copy-caption".to_string(),
                content: "# Caption\n\nUpdated by scripted AI MCP agent.\n".to_string(),
            },
            Command::UpsertCopyDoc {
                path: "docs/ai-notes.md".to_string(),
                content: "# AI Notes\n\nCreated by scripted AI MCP agent.\n".to_string(),
            },
        ],
    )
    .expect("valid e2e transaction")
}

async fn wait_for_turn_and_export(
    ws: &mut WsEventStream,
    client: &DaemonClient,
    mirror: &mut DocumentMirror,
    project_dir: &str,
    thread_id: &str,
    turn_id: &str,
) -> (Vec<AgentEvent>, bool, bool, Option<zondad::ExportJobRecord>) {
    let mut events = Vec::new();
    let mut saw_diff = false;
    let mut saw_export_event = false;
    let mut export_terminal = false;
    let mut terminal_export_job = None;
    let mut turn_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(50);
    while !(turn_done && export_terminal) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for turn + export completion; events={events:?}, saw_diff={saw_diff}, saw_export={saw_export_event}"
        );
        let msg = tokio::time::timeout(remaining, ws.next_message())
            .await
            .expect("timed out waiting for WS message")
            .expect("WS closed early")
            .expect("WS decode");
        match &msg {
            WsServerMessage::Diff {
                project_dir: dir, ..
            } if dir == project_dir => {
                saw_diff = true;
                let outcome = mirror
                    .apply_ws_message(client, &msg)
                    .await
                    .expect("apply diff to DocumentMirror");
                assert!(
                    matches!(
                        outcome,
                        Some(MirrorSyncOutcome::Applied { .. })
                            | Some(MirrorSyncOutcome::Resynced { .. })
                            | None
                    ),
                    "unexpected mirror outcome: {outcome:?}"
                );
            }
            WsServerMessage::ExportJobEvent {
                project_dir: dir,
                job,
                ..
            } if dir == project_dir => {
                saw_export_event = true;
                if job.progress.is_terminal() {
                    export_terminal = true;
                    terminal_export_job = Some(job.clone());
                }
            }
            WsServerMessage::AgentEvent {
                project_dir: dir,
                thread_id: tid,
                turn_id: turn,
                event,
                ..
            } if dir == project_dir && tid == thread_id && turn == turn_id => match event {
                AgentEvent::TurnCompleted { .. } => {
                    events.push(event.clone());
                    turn_done = true;
                }
                AgentEvent::TurnFailed { .. } => {
                    panic!("scripted AI-native turn failed: {event:?}");
                }
                _ => events.push(event.clone()),
            },
            _ => {}
        }
    }
    (events, saw_diff, saw_export_event, terminal_export_job)
}

#[tokio::test]
async fn scripted_ai_native_mcp_turn_full_workflow_persists_state_docs_snapshots_and_mirror() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let source_dir = tmp.path().join("sources");
    fs::create_dir_all(&source_dir).expect("mkdir sources");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    let source_img = source_dir.join("source_quad.png");
    let source_video = source_dir.join("source_av.mp4");
    fs::copy(fixture_quad_png(), &source_img).expect("copy source image");
    fs::copy(fixture_av_mp4(), &source_video).expect("copy source video");
    let img_sha_before = sha256_file(&source_img).expect("image sha before");
    let video_sha_before = sha256_file(&source_video).expect("video sha before");

    let project_dir = seed_e2e_project(&tmp, &source_img, &source_video);
    let project_str = project_dir.to_string_lossy().into_owned();
    let zonda_json_path = project_dir.join("zonda.json");
    let pre_turn_zonda_json = fs::read(&zonda_json_path).expect("read pre-turn zonda.json");

    let tx = build_e2e_transaction();
    let tx_value = serde_json::to_value(&tx).expect("serialize e2e transaction");
    let script_path = tmp.path().join("ai_native_e2e_script.json");
    let script = json!({
        "steps": [
            {
                "id": "inspect",
                "title": "Inspect Project",
                "kind": "read",
                "tool": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "list-plugins",
                "title": "List Plugins",
                "kind": "read",
                "tool": MCP_TOOL_LIST_PLUGINS,
                "arguments": { "project_dir": "$CWD", "kind": "all" }
            },
            {
                "id": "describe",
                "title": "Describe Commands",
                "kind": "read",
                "tool": MCP_TOOL_DESCRIBE_COMMANDS,
                "arguments": { "filter": "audio" }
            },
            {
                "id": "brand",
                "title": "Apply Brand Kit",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_BRAND_KIT,
                "arguments": { "project_dir": "$CWD", "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID }
            },
            {
                "id": "preset",
                "title": "Apply Platform Preset",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_PLATFORM_PRESET,
                "arguments": {
                    "project_dir": "$CWD",
                    "composition_id": "comp-timed",
                    "preset_id": PRESET_ID_9_16
                }
            },
            {
                "id": "dispatch",
                "title": "Dispatch Full Edit Transaction",
                "kind": "edit",
                "tool": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": { "project_dir": "$CWD", "transaction": tx_value }
            },
            {
                "id": "filter",
                "title": "Apply WGSL Filter",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_SHADER_FILTER,
                "arguments": {
                    "project_dir": "$CWD",
                    "shader_id": SHADER_FILTER_COLOR_GRADE_ID,
                    "target": {
                        "target_kind": "track_clip",
                        "composition_id": "comp-timed",
                        "track_id": "track-video",
                        "clip_id": "clip-video-main"
                    },
                    "binding_id": "filter-e2e",
                    "params": {}
                }
            },
            {
                "id": "caption",
                "title": "Apply Caption Style",
                "kind": "edit",
                "tool": MCP_TOOL_APPLY_CAPTION_STYLE,
                "arguments": {
                    "project_dir": "$CWD",
                    "composition_id": "comp-timed",
                    "track_id": "track-captions",
                    "preset_id": CAPTION_STYLE_WORD_HIGHLIGHT_ID
                }
            },
            {
                "id": "render",
                "title": "Render QA Frame",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-static",
                    "target": { "kind": "page", "page_index": 0 },
                    "show_safe_zones": false
                }
            },
            {
                "id": "export-start",
                "title": "Start Export Job",
                "kind": "edit",
                "tool": MCP_TOOL_EXPORT_START,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-static",
                    "format": "png",
                    "output_name": "ai-native-export.png"
                }
            },
            {
                "id": "export-status",
                "title": "Check Export Status",
                "kind": "read",
                "tool": MCP_TOOL_EXPORT_STATUS,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "undo",
                "title": "Undo Caption Style",
                "kind": "edit",
                "tool": MCP_TOOL_UNDO,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "redo",
                "title": "Redo Caption Style",
                "kind": "edit",
                "tool": MCP_TOOL_REDO,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "snapshot",
                "title": "Create Snapshot",
                "kind": "edit",
                "tool": MCP_TOOL_CREATE_SNAPSHOT,
                "arguments": { "project_dir": "$CWD", "label": "ai-native checkpoint" }
            },
            {
                "id": "list-snapshots",
                "title": "List Snapshots",
                "kind": "read",
                "tool": MCP_TOOL_LIST_SNAPSHOTS,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "restore",
                "title": "Restore Checkpoint Snapshot",
                "kind": "edit",
                "tool": MCP_TOOL_RESTORE_SNAPSHOT,
                "arguments": { "project_dir": "$CWD", "snapshot_id": "snap-000002" }
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("serialize script"),
    )
    .expect("write e2e script");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("hello").expect("decode");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("mirror baseline");

    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("ai-native-e2e-thread".to_string()),
            title: Some("AI-Native E2E Thread".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start scripted chat thread");
    assert_eq!(started.thread.id, "ai-native-e2e-thread");

    let prompt = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "ai-native-e2e-thread".to_string(),
            prompt: "[mcp-script] Run full AI-native studio workflow".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send scripted E2E prompt");

    let (events, saw_diff, saw_export_event, terminal_export_job) = wait_for_turn_and_export(
        &mut ws,
        &client,
        &mut mirror,
        &project_str,
        "ai-native-e2e-thread",
        &prompt.turn_id,
    )
    .await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "scripted E2E turn must complete with EndTurn: {events:?}"
    );
    assert!(
        saw_diff,
        "scripted MCP mutations must broadcast WS Diff messages"
    );
    assert!(
        saw_export_event,
        "export_start must broadcast WsServerMessage::ExportJobEvent"
    );
    if let Some(job) = terminal_export_job.as_ref() {
        assert!(job.progress.is_terminal());
    }

    // Persisted thread and tool steps.
    let thread = client
        .get_chat_thread(&project_dir, "ai-native-e2e-thread")
        .await
        .expect("get persisted thread")
        .thread;
    assert_eq!(thread.turns.len(), 1);
    assert_eq!(thread.turns[0].status, zonda_acp::TurnStatus::Completed);
    assert_eq!(thread.turns[0].steps.len(), 16);
    assert!(
        thread.turns[0]
            .assistant_text
            .contains("Completed scripted ACP turn")
    );

    // Persisted zonda.json + Copy Docs state.
    let post_turn_zonda_json = fs::read(&zonda_json_path).expect("read post-turn zonda.json");
    assert_ne!(post_turn_zonda_json, pre_turn_zonda_json);
    let (_, project) = load_project_dir(&project_dir).expect("load persisted project");
    let CompositionKind::Static { pages } = &project.compositions["comp-main"].body else {
        panic!("expected static comp-main");
    };
    let headline = pages[0]
        .layers
        .iter()
        .find(|layer| layer.id == "layer-headline")
        .expect("layer-headline");
    assert_eq!(headline.name, "AI Headline");
    assert_eq!(headline.opacity, 0.9);
    assert!(matches!(
        &headline.content,
        LayerKind::Text { text, language, .. }
            if text == "AI Edited Headline" && language == "en"
    ));
    let hero = pages[0]
        .layers
        .iter()
        .find(|layer| layer.id == "layer-hero")
        .expect("layer-hero");
    assert_eq!(hero.name, "AI Hero");
    assert_eq!(hero.opacity, 0.8);
    assert_eq!(hero.transform.x, 48.0);

    let CompositionKind::Timed { timeline } = &project.compositions["comp-timed"].body else {
        panic!("expected timed comp-timed");
    };
    let added_clip = timeline
        .tracks
        .iter()
        .find(|track| track.id == "track-video")
        .and_then(|track| track.clips.iter().find(|clip| clip.id == "clip-added"))
        .expect("clip-added persisted");
    assert_eq!(added_clip.name, "Added Clip Updated");
    assert_eq!(added_clip.opacity, 0.75);
    assert_eq!(added_clip.duration, Ticks::from_millis(400).expect("400ms"));
    let audio_tracks = project.audio_tracks("comp-timed");
    let audio_track = audio_tracks
        .iter()
        .find(|track| track.id == "audio-added")
        .expect("audio-added track persisted");
    assert_eq!(audio_track.name, "AI Audio Mix");
    assert_eq!(audio_track.gain, 1.2);
    assert!(!audio_track.muted);
    assert!(
        audio_track
            .clips
            .iter()
            .any(|clip| clip.id == "audio-added-clip")
    );
    assert!(
        read_applied_brand_kit(&project)
            .expect("read brand kit")
            .is_some()
    );
    assert_eq!(
        read_applied_platform_preset(&project, "comp-timed")
            .expect("read preset")
            .expect("preset present")
            .aspect_ratio,
        "9:16"
    );
    assert!(
        read_applied_caption_styles(&project)
            .expect("read caption styles")
            .expect("caption styles ext present")
            .tracks
            .get("comp-timed")
            .and_then(|tracks| tracks.get("track-captions"))
            .is_some()
    );
    let shader_ext = zonda_doc::read_shader_effects_ext(&project)
        .expect("read shader effects")
        .expect("shader effects ext present");
    assert!(
        shader_ext
            .clip_filters
            .get("comp-timed")
            .and_then(|tracks| tracks.get("track-video"))
            .and_then(|clips| clips.get("clip-video-main"))
            .is_some_and(|chain| chain.iter().any(|binding| binding.id == "filter-e2e"))
    );

    assert_eq!(
        read_copy_doc(&project_dir, "docs/caption.md").expect("read caption doc"),
        "# Caption\n\nUpdated by scripted AI MCP agent.\n"
    );
    assert_eq!(
        read_copy_doc(&project_dir, "docs/ai-notes.md").expect("read ai notes doc"),
        "# AI Notes\n\nCreated by scripted AI MCP agent.\n"
    );

    // Mirror parity with persisted project state.
    assert_eq!(mirror.project().compositions, project.compositions);
    assert_eq!(mirror.project().deliverables, project.deliverables);
    assert_eq!(mirror.project().variables, project.variables);
    assert_eq!(mirror.project().ext, project.ext);
    assert_eq!(mirror.project().audio_tracks, project.audio_tracks);
    assert_eq!(mirror.project().media, project.media);
    assert_eq!(mirror.project().transcripts, project.transcripts);
    assert_eq!(
        mirror.copy_doc_content("docs/caption.md"),
        Some("# Caption\n\nUpdated by scripted AI MCP agent.\n")
    );
    assert_eq!(
        mirror.copy_doc_content("docs/ai-notes.md"),
        Some("# AI Notes\n\nCreated by scripted AI MCP agent.\n")
    );

    // Exactly one automatic pre-turn + post-turn snapshot, plus the named checkpoint snapshot.
    let mut snapshots = Vec::new();
    let snap_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        snapshots = client
            .list_time_travel_snapshots(&project_dir)
            .await
            .expect("list snapshots")
            .snapshots;
        let auto_count = snapshots
            .iter()
            .filter(|s| s.kind == SnapshotKind::Auto)
            .count();
        if auto_count == 2 || Instant::now() >= snap_deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let autos: Vec<_> = snapshots
        .iter()
        .filter(|s| s.kind == SnapshotKind::Auto)
        .collect();
    assert_eq!(
        autos.len(),
        2,
        "expected exactly 2 Auto snapshots: {snapshots:?}"
    );
    let pre = autos
        .iter()
        .find(|s| s.label.contains("pre-turn"))
        .unwrap_or_else(|| panic!("missing pre-turn snapshot: {snapshots:?}"));
    let post = autos
        .iter()
        .find(|s| s.label.contains("post-turn"))
        .unwrap_or_else(|| panic!("missing post-turn snapshot: {snapshots:?}"));
    assert_eq!(pre.revision, 0);
    assert!(post.revision > pre.revision);
    assert!(
        snapshots
            .iter()
            .any(|s| s.kind == SnapshotKind::Named && s.label == "ai-native checkpoint"),
        "explicit create_snapshot must create named snapshot: {snapshots:?}"
    );

    // Export job output (if completed) stays strictly inside <project>/exports/.
    if let Some(job) = terminal_export_job.as_ref()
        && matches!(job.progress.state, zonda_media::ExportJobState::Completed)
    {
        let exports = fs::canonicalize(project_dir.join(EXPORTS_DIR_NAME)).expect("exports dir");
        for output in &job.output_paths {
            let canonical = fs::canonicalize(output).expect("canonicalize export output");
            assert!(canonical.starts_with(&exports));
        }
    }

    // Source media files remain completely untouched.
    assert_eq!(
        sha256_file(&source_img).expect("source image sha after"),
        img_sha_before
    );
    assert_eq!(
        sha256_file(&source_video).expect("source video sha after"),
        video_sha_before
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

fn seed_adversarial_project(root: &Path, title: &str) -> PathBuf {
    let (canonical, mut project) =
        init_project_in_dir(root, title, "2026-12-19T10:00:00Z").expect("init project");
    project.media.insert(
        "media-video".to_string(),
        SmartMedia {
            id: "media-video".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/video.mp4".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 1_024,
            width: 64,
            height: 64,
            duration: Some(Ticks::from_seconds(1).expect("1s")),
        },
    );
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![
                        Layer {
                            id: "layer-free".to_string(),
                            name: "Free".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: transform(32.0, 32.0),
                            content: LayerKind::Text {
                                text: "Free".to_string(),
                                language: "en".to_string(),
                                style: text_style(16.0),
                            },
                        },
                        Layer {
                            id: "layer-locked".to_string(),
                            name: "Locked".to_string(),
                            visible: true,
                            locked: true,
                            opacity: 1.0,
                            transform: transform(32.0, 32.0),
                            content: LayerKind::Text {
                                text: "Locked".to_string(),
                                language: "en".to_string(),
                                style: text_style(16.0),
                            },
                        },
                    ],
                }],
            },
        },
    );
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(2).expect("2s"),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Clip".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: Ticks::from_millis(500).expect("500ms"),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: transform(32.0, 32.0),
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Main PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical, &project).expect("save adversarial project");
    canonical
}

async fn wait_for_persisted_turn(
    client: &DaemonClient,
    project_dir: &Path,
    thread_id: &str,
) -> zonda_acp::ChatThread {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let thread = client
            .get_chat_thread(project_dir, thread_id)
            .await
            .expect("get chat thread")
            .thread;
        if !thread.turns.is_empty()
            && thread
                .turns
                .iter()
                .all(|turn| turn.status != zonda_acp::TurnStatus::Running)
        {
            return thread;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for persisted turn in `{thread_id}`"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn adversarial_origin_host_cross_project_session_token_traversal_float_ticks_and_locked_layers_rejected()
 {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    let project_a = seed_adversarial_project(&tmp.path().join("project-a"), "Project A");
    let project_b = seed_adversarial_project(&tmp.path().join("project-b"), "Project B");
    let project_a_str = project_a.to_string_lossy().into_owned();
    let project_b_str = project_b.to_string_lossy().into_owned();
    let outside_secret = tmp.path().join("outside-secret.md");
    fs::write(&outside_secret, "TOP SECRET OUTSIDE PROJECT").expect("write outside secret");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");
    let port = daemon.addr().port();
    let daemon_token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Foreign Origin and invalid Host rejected on /v1/mcp.
    let valid_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {}
    }))
    .expect("serialize tools/list");
    let origin_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {daemon_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &origin_req);
    assert_eq!(status, 403, "foreign Origin on /v1/mcp must return 403");
    let host_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {daemon_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &host_req);
    assert_eq!(status, 403, "invalid Host on /v1/mcp must return 403");
    let missing_auth_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
        valid_body.len()
    );
    let (status, _, _) = send_raw_http(port, &missing_auth_req);
    assert_eq!(
        status, 401,
        "missing Authorization on /v1/mcp must return 401"
    );

    // 2. Mint a session-scoped MCP token for project A via mock ACP echo.
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("adv-thread-a".to_string()),
            title: Some("Adversarial Session Token".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start chat thread A");
    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_a_str.clone(),
            thread_id: "adv-thread-a".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send echo servers prompt");
    let thread = wait_for_persisted_turn(&client, &project_a, "adv-thread-a").await;
    let servers: Vec<McpServerConfig> =
        serde_json::from_str(&thread.turns[0].assistant_text).expect("decode mcpServers echo");
    let session_token = servers
        .iter()
        .find_map(|cfg| match &cfg.transport {
            McpTransport::Http { headers, .. } => headers
                .get("Authorization")
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(ToOwned::to_owned),
            McpTransport::Stdio { .. } => None,
        })
        .expect("session MCP bearer token");
    assert_ne!(session_token, daemon_token);

    // Session token works for project A when project_dir is omitted.
    let own = mcp_ok(port, &session_token, MCP_TOOL_INSPECT_PROJECT, json!({}));
    assert_eq!(own["project"]["title"], "Project A");

    // Cross-project access with project_dir B fails closed.
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_INSPECT_PROJECT,
        json!({ "project_dir": project_b_str }),
        "cross-project inspect_project with session token",
    );
    assert_mcp_rejected(
        port,
        &session_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_b_str,
            "transaction": {
                "label": "Cross-project escape",
                "commands": [{
                    "type": "set_project_title",
                    "title": "Hijacked"
                }]
            }
        }),
        "cross-project dispatch_transaction with session token",
    );
    let (_, project_b_state) = load_project_dir(&project_b).expect("load project B");
    assert_eq!(project_b_state.title, "Project B");
    assert_eq!(
        client
            .snapshot(&project_b)
            .await
            .expect("snapshot B")
            .revision,
        0
    );

    // 3. Path traversal rejected on media import/export/copy-doc/transaction MCP args.
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_IMPORT_MEDIA,
        json!({
            "project_dir": project_a_str,
            "source_path": "../outside-secret.md"
        }),
        "traversal import_media source_path",
    );
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_EXPORT_START,
        json!({
            "project_dir": project_a_str,
            "deliverable_id": "deliv-main",
            "format": "png",
            "output_name": "../escape.png"
        }),
        "traversal export output_name",
    );
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_INSPECT_COPY_DOCS,
        json!({
            "project_dir": project_a_str,
            "path": "docs/../../outside-secret.md"
        }),
        "traversal inspect_copy_docs path",
    );
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_a_str,
            "transaction": {
                "label": "Traversal copy doc",
                "commands": [{
                    "type": "upsert_copy_doc",
                    "path": "docs/../../outside-secret.md",
                    "content": "OVERWRITTEN"
                }]
            }
        }),
        "traversal UpsertCopyDoc path",
    );
    assert_eq!(
        fs::read_to_string(&outside_secret).expect("read outside secret"),
        "TOP SECRET OUTSIDE PROJECT",
        "outside file must remain untouched"
    );
    assert!(
        !tmp.path().join("escape.png").exists(),
        "traversal export must not create files outside project exports"
    );

    // 4. Float ticks and negative ticks rejected by dispatch_transaction.
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_a_str,
            "transaction": {
                "label": "Float tick attempt",
                "commands": [{
                    "type": "update_timeline",
                    "composition_id": "comp-timed",
                    "duration": 1.5
                }]
            }
        }),
        "float tick UpdateTimeline duration",
    );
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_a_str,
            "transaction": {
                "label": "Negative tick attempt",
                "commands": [{
                    "type": "update_timeline",
                    "composition_id": "comp-timed",
                    "duration": -5
                }]
            }
        }),
        "negative tick UpdateTimeline duration",
    );

    // 5. Locked layer rejection on UpdateLayer and RemoveLayer.
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_a_str,
            "transaction": {
                "label": "Update locked layer attempt",
                "commands": [{
                    "type": "update_layer",
                    "composition_id": "comp-main",
                    "page_id": "page-1",
                    "layer_id": "layer-locked",
                    "name": "Should Not Apply"
                }]
            }
        }),
        "UpdateLayer on locked layer",
    );
    assert_mcp_rejected(
        port,
        &daemon_token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_a_str,
            "transaction": {
                "label": "Remove locked layer attempt",
                "commands": [{
                    "type": "remove_layer",
                    "composition_id": "comp-main",
                    "page_id": "page-1",
                    "layer_id": "layer-locked"
                }]
            }
        }),
        "RemoveLayer on locked layer",
    );

    // All rejected mutations leave project A unchanged at revision 0.
    let (_, project_a_state) = load_project_dir(&project_a).expect("load project A");
    let CompositionKind::Static { pages } = &project_a_state.compositions["comp-main"].body else {
        panic!("expected static comp-main");
    };
    let locked = pages[0]
        .layers
        .iter()
        .find(|layer| layer.id == "layer-locked")
        .expect("locked layer");
    assert_eq!(locked.name, "Locked");
    assert_eq!(
        client
            .snapshot(&project_a)
            .await
            .expect("snapshot A")
            .revision,
        0
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[test]
fn bundled_starter_skills_en_and_es_document_expanded_ai_native_toolkit() {
    let skills = builtin_starter_skills().expect("builtin starter skills");
    assert_eq!(skills.len(), BUILTIN_STARTER_SKILL_IDS.len());
    let ids: Vec<&str> = skills.iter().map(|skill| skill.id.as_str()).collect();
    for expected in BUILTIN_STARTER_SKILL_IDS {
        assert!(
            ids.contains(&expected),
            "missing bundled starter skill `{expected}`; got {ids:?}"
        );
    }
    for skill in &skills {
        let en = skill.for_locale("en");
        let es = skill.for_locale("es");
        assert_eq!(en.locale, "en");
        assert_eq!(es.locale, "es");
        assert!(!en.body.trim().is_empty());
        assert!(!es.body.trim().is_empty());
        assert_ne!(
            en.body, es.body,
            "starter skill `{}` must localize between en and es",
            skill.id
        );
        for (locale, body) in [("en", en.body), ("es", es.body)] {
            for required in [
                "list_plugins",
                "describe_commands",
                "render_frame",
                "export_start",
            ] {
                assert!(
                    body.contains(required),
                    "starter skill `{}` ({locale}) must mention `{required}`",
                    skill.id
                );
            }
            let lower = body.to_ascii_lowercase();
            assert!(
                lower.contains("video") && lower.contains("audio"),
                "starter skill `{}` ({locale}) must document video & audio editing",
                skill.id
            );
        }
    }
}
