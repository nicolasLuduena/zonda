//! Frozen acceptance tests for Ticket #144 (`zonda-engine` / `zonda-acp` / `zondad`):
//! - Read-only `ProjectEngine::load_snapshot` without altering live `zonda.json`, revision, or undo/redo stacks
//! - Snapshot-addressed `render_frame` via BOTH MCP tool (`render_frame` with `snapshot_id`) and
//!   HTTP `POST /v1/projects/render-frame` for static Pages and timed `zonda-time` Ticks
//! - Persisted `TurnSnapshotLink` & deterministic `TurnDiffSummary` on mutating ACP turns in
//!   `.zonda/chats/<thread>.json` (and omission on read-only turns), exposed via `POST /v1/chats/turn-diff`
//! - Atomic 1-click turn undo via `POST /v1/chats/undo-turn` (with 409 Conflict guard when an agent
//!   turn is active on the project)
//! - ADR-0002 adversarial checks on all new HTTP endpoints (401 auth, 403 foreign Origin / spoofed Host,
//!   400 traversal / invalid IDs)

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, ChatStore, MCP_TOOL_RENDER_FRAME, RenderFrameTarget, StopReason,
    find_mock_acp_binary, zonda_mcp_tool_descriptors,
};
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, DOCS_DIR_NAME, Deliverable, EvaluatedLayer,
    ExportFormat, INTERNALS_DIR_NAME, Layer, LayerKind, PROJECT_FILE_NAME, Page, TextAlignment,
    TextStyle, Timeline, Track, TrackKind, Transform2D, Variable, VariableId, VariableValue,
    eval_deliverable_at, eval_deliverable_pages, import_image_copy, init_project_in_dir,
    load_project_dir, resolve_smart_media_path, save_project_dir, sha256_bytes,
    write_copy_doc_atomic,
};
use zonda_engine::{LoadedSnapshot, ProjectEngine};
use zonda_media::{ColorRange, ColorSpace, ImportOptions, decode_frame_at, smart_media_import};
use zonda_proto::{Command as ProtoCommand, Transaction, TurnDiffSummary, TurnSnapshotLink};
use zonda_render::{
    OffscreenGpu, SceneRenderer, Yuv420pPlaneData, YuvColorRange, YuvColorSpace,
    compare_rgba_images, decode_png_bytes, yuv_layer_cache_key,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, ChatTurnDiffRequest, ChatTurnDiffResponse,
    ChatUndoTurnRequest, DaemonClient, DaemonConfig, RenderFrameHttpRequest, WsEventStream,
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

fn fixture_quad_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn fixture_bt709_mp4_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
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
            .expect("build zonda-mock-acp binary for integration test");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
    })
    .clone()
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status_line = head.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, head.to_string(), body.to_string())
}

fn post_json_raw(port: u16, path: &str, token: &str, payload: &Value) -> (u16, String) {
    let body = serde_json::to_string(payload).expect("serialize JSON payload");
    let raw = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, resp_body) = send_raw_http(port, &raw);
    (status, resp_body)
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let (status, resp_body) = post_json_raw(port, "/v1/mcp", token, payload);
    let parsed: Value = serde_json::from_str(&resp_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {resp_body}")
    });
    (status, parsed)
}

fn seed_turn_diff_project(tmp: &TempDir, name: &str) -> PathBuf {
    let source_dir = tmp.path().join(format!("{name}-sources"));
    fs::create_dir_all(&source_dir).expect("create source dir");
    let external_image = source_dir.join("quad.png");
    let external_video = source_dir.join("bt709_quads.mp4");
    fs::copy(fixture_quad_path(), &external_image).expect("copy quad fixture");
    fs::copy(fixture_bt709_mp4_path(), &external_video).expect("copy mp4 fixture");

    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Turn Diff Studio", "2026-12-20T10:00:00Z")
            .expect("init project");

    let img_media = import_image_copy(&canonical_dir, &external_image, "media-quad", None)
        .expect("import image");
    project.media.insert(img_media.id.clone(), img_media);

    let vid_media = smart_media_import(
        &canonical_dir,
        &external_video,
        "media-bt709",
        ImportOptions {
            asset_file_name: None,
            is_ai_generated: false,
        },
    )
    .expect("import video");
    project.media.insert(vid_media.id.clone(), vid_media);

    let accent_id = VariableId::new("color.accent").expect("var id");
    project.variables.insert(
        accent_id.clone(),
        Variable {
            id: accent_id,
            name: Some("Accent".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(245, 158, 11, 255)),
            ext: BTreeMap::new(),
        },
    );

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Original Cover".to_string(),
                    width: 160,
                    height: 160,
                    background: ColorRgba::from_u8(16, 24, 48, 255),
                    layers: vec![
                        Layer {
                            id: "layer-quad".to_string(),
                            name: "Quad Hero".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 56.0,
                                y: 56.0,
                                scale_x: 6.0,
                                scale_y: 6.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-title".to_string(),
                            name: "Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 80.0,
                                y: 120.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Before Turn".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 18.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(140.0),
                                },
                            },
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Carousel PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 160,
            copy_docs: Vec::new(),
        },
    );

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Video Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(8, 12, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-main".to_string(),
                            name: "BT.709 Quads".to_string(),
                            media_id: "media-bt709".to_string(),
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
                    }],
                },
            },
        },
    );

    project.deliverables.insert(
        "deliv-video".to_string(),
        Deliverable {
            id: "deliv-video".to_string(),
            name: "Reel Cut".to_string(),
            composition_id: "comp-video".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");

    let _ = write_copy_doc_atomic(
        &canonical_dir,
        "docs/caption.md",
        "# Launch Caption\n\nOriginal copy before AI turn.\n",
    )
    .expect("write initial copy doc");

    canonical_dir
}

fn render_direct_timed_frame_bytes(
    project_dir: &Path,
    project: &zonda_doc::Project,
    deliverable_id: &str,
    tick: i64,
    export_name: &str,
) -> Vec<u8> {
    let gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let frame = eval_deliverable_at(project, deliverable_id, Ticks::new(tick))
        .expect("eval timed deliverable");
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());
    for layer in &frame.layers {
        if let EvaluatedLayer::Video(vlayer) = layer {
            let media = project.media.get(&vlayer.media_id).expect("video media");
            let src = resolve_smart_media_path(project_dir, media).expect("media path");
            let decoded = decode_frame_at(&src, vlayer.source_time).expect("decode video");
            let cs = match decoded.color_space {
                ColorSpace::Bt709 => YuvColorSpace::Bt709,
                ColorSpace::Bt601 => YuvColorSpace::Bt601,
            };
            let cr = match decoded.color_range {
                ColorRange::Limited => YuvColorRange::Limited,
                ColorRange::Full => YuvColorRange::Full,
            };
            let key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
            renderer
                .upload_yuv420p(
                    gpu.device(),
                    gpu.queue(),
                    &key,
                    Yuv420pPlaneData {
                        width: decoded.width,
                        height: decoded.height,
                        y_plane: &decoded.y_plane,
                        u_plane: &decoded.u_plane,
                        v_plane: &decoded.v_plane,
                        y_stride: decoded.y_stride,
                        uv_stride: decoded.uv_stride,
                        color_space: cs,
                        color_range: cr,
                    },
                )
                .expect("upload yuv");
        }
    }
    let _ = gpu
        .export_frame_png(&mut renderer, project_dir, &frame, Path::new(export_name))
        .expect("export direct timed frame");
    fs::read(project_dir.join("exports").join(export_name)).expect("read exported timed png")
}

async fn wait_for_ws_turn_completion(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
            .await
            .expect("timed out waiting for WS turn completion")
            .expect("WS closed before turn completion")
            .expect("WS decode");

        if let WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            event,
            ..
        } = msg
            && project_dir == expected_project
            && thread_id == expected_thread
            && turn_id == expected_turn
        {
            let done = matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if done {
                return events;
            }
        }
    }
}

#[test]
fn mcp_render_frame_descriptor_exposes_optional_snapshot_id_property() {
    let descriptors = zonda_mcp_tool_descriptors();
    let render_desc = descriptors
        .iter()
        .find(|d| d.name == MCP_TOOL_RENDER_FRAME)
        .expect("render_frame descriptor");
    let props = render_desc.input_schema["properties"]
        .as_object()
        .expect("properties object");
    assert!(
        props.contains_key("snapshot_id"),
        "render_frame MCP schema must expose optional `snapshot_id` property"
    );
}

#[tokio::test]
async fn snapshot_addressed_render_frame_matches_historical_pixels_read_only_for_static_and_timed() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_turn_diff_project(&tmp, "snap-render-proj");
    let project_str = canonical_project.to_string_lossy().into_owned();
    let qa_cache_root = canonical_project
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("qa");

    // Capture reference offscreen renders of the BEFORE state (rev 0) directly via zonda-render.
    let (_, before_project) = load_project_dir(&canonical_project).expect("load before project");
    let before_scenes =
        eval_deliverable_pages(&before_project, "deliv-static").expect("eval before static");
    let gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let before_static_report = gpu
        .export_scenes(
            &mut renderer,
            &canonical_project,
            &before_scenes,
            ExportFormat::Png,
            "ref_before_static",
        )
        .expect("export ref before static");
    let ref_before_static_bytes =
        fs::read(&before_static_report.output_paths[0]).expect("read ref before static png");
    let ref_before_timed_bytes = render_direct_timed_frame_bytes(
        &canonical_project,
        &before_project,
        "deliv-video",
        0,
        "ref_before_timed.png",
    );

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Create baseline Time Travel Snapshot at rev 0.
    let pre_snap = client
        .create_time_travel_snapshot(&canonical_project, "Before visual edits")
        .await
        .expect("create pre snapshot")
        .snapshot;
    assert_eq!(pre_snap.revision, 0);

    // 2. Mutate BOTH static page 0 AND timed video clip so live pixels diverge visibly from rev 0.
    let mutate_tx = Transaction::new(
        "Mutate static and timed compositions",
        vec![
            ProtoCommand::TransformLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-quad".to_string(),
                transform: Transform2D {
                    x: 112.0,
                    y: 44.0,
                    scale_x: 4.0,
                    scale_y: 4.0,
                    rotation_deg: 25.0,
                },
            },
            ProtoCommand::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: Layer {
                    id: "layer-badge".to_string(),
                    name: "After Badge".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 80.0,
                        y: 80.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Text {
                        text: "AFTER EDIT".to_string(),
                        language: "en".to_string(),
                        style: TextStyle {
                            font_family: "Liberation Sans".to_string(),
                            font_size: 22.0,
                            font_weight: 700,
                            color: ColorRgba::from_u8(245, 158, 11, 255),
                            alignment: TextAlignment::Center,
                            max_width: Some(150.0),
                        },
                    },
                },
                index: None,
            },
            ProtoCommand::UpdateClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-main".to_string(),
                name: None,
                media_id: None,
                timeline_in: None,
                duration: None,
                source_in: None,
                playback_rate: None,
                opacity: Some(0.35),
                transform: None,
            },
            ProtoCommand::UpsertCopyDoc {
                path: "docs/caption.md".to_string(),
                content: "# Mutated Caption\n\nLive edited copy.\n".to_string(),
            },
        ],
    )
    .expect("construct mutate tx");
    let tx_resp = client
        .dispatch_tx(&canonical_project, mutate_tx)
        .await
        .expect("dispatch mutate tx");
    assert_eq!(tx_resp.revision, 1);

    // Verify ProjectEngine::load_snapshot reads immutable snapshot cleanly without mutating anything.
    let engine_before = ProjectEngine::open(&canonical_project).expect("open ProjectEngine");
    let zonda_json_before =
        fs::read(canonical_project.join(PROJECT_FILE_NAME)).expect("read live zonda.json");
    let rev_before = engine_before.revision();
    let undo_len_before = engine_before.undo_len();
    let redo_len_before = engine_before.redo_len();
    assert_eq!(rev_before, 1);
    assert_eq!(undo_len_before, 1);
    assert_eq!(redo_len_before, 0);

    let loaded: LoadedSnapshot = engine_before
        .load_snapshot(&pre_snap.snapshot_id)
        .expect("load_snapshot read-only");
    assert_eq!(loaded.metadata.snapshot_id, pre_snap.snapshot_id);
    assert_eq!(loaded.metadata.revision, 0);
    assert_eq!(loaded.project, before_project);
    assert!(
        loaded
            .copy_docs
            .get("docs/caption.md")
            .is_some_and(|c| c.contains("Original copy before AI turn.")),
        "LoadedSnapshot must restore captured Copy Docs"
    );
    assert!(engine_before.load_snapshot("snap-999999").is_err());
    assert!(engine_before.load_snapshot("../escape").is_err());

    // 3. Render LIVE static page 0 (snapshot_id: None) vs HISTORICAL static page 0 via HTTP POST /v1/projects/render-frame.
    let live_static = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-static".to_string(),
            target: RenderFrameTarget::Page { page_index: 0 },
            show_safe_zones: false,
            snapshot_id: None,
        })
        .await
        .expect("HTTP render_frame live static");
    let live_static_bytes = fs::read(&live_static.output_path).expect("read live static png");
    assert_ne!(
        live_static_bytes, ref_before_static_bytes,
        "mutated live static render must visibly differ from pre-edit baseline"
    );

    let hist_static_http = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-static".to_string(),
            target: RenderFrameTarget::Page { page_index: 0 },
            show_safe_zones: false,
            snapshot_id: Some(pre_snap.snapshot_id.clone()),
        })
        .await
        .expect("HTTP render_frame historical static");
    assert!(
        Path::new(&hist_static_http.output_path).starts_with(&qa_cache_root),
        "snapshot render_frame output must stay under .zonda/cache/qa/"
    );
    let hist_static_http_bytes =
        fs::read(&hist_static_http.output_path).expect("read hist static png");
    assert_eq!(
        hist_static_http.sha256,
        sha256_bytes(&hist_static_http_bytes)
    );
    assert_eq!(
        hist_static_http_bytes, ref_before_static_bytes,
        "HTTP snapshot-addressed static render must match baseline offscreen export byte-for-byte"
    );
    assert_eq!(
        compare_rgba_images(
            &decode_png_bytes(&hist_static_http_bytes).expect("decode hist static"),
            &before_static_report.rendered_pages[0],
        )
        .expect("compare static")
        .max_channel_delta,
        0
    );

    // 4. Render HISTORICAL static page 0 via MCP `render_frame` tool with explicit `snapshot_id`.
    let (mcp_status, mcp_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-static",
                    "target": { "kind": "page", "page_index": 0 },
                    "show_safe_zones": false,
                    "snapshot_id": pre_snap.snapshot_id
                }
            }
        }),
    );
    assert_eq!(mcp_status, 200);
    assert_eq!(mcp_resp["result"]["isError"], false, "resp: {mcp_resp}");
    let mcp_out_path = mcp_resp["result"]["structuredContent"]["output_path"]
        .as_str()
        .expect("mcp output_path");
    let mcp_hist_bytes = fs::read(mcp_out_path).expect("read mcp hist png");
    assert_eq!(
        mcp_hist_bytes, ref_before_static_bytes,
        "MCP snapshot-addressed render_frame must match historical snapshot byte-for-byte"
    );

    // 5. Render LIVE vs HISTORICAL timed video tick 0 via HTTP POST /v1/projects/render-frame.
    let live_timed = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-video".to_string(),
            target: RenderFrameTarget::Tick { ticks: 0 },
            show_safe_zones: false,
            snapshot_id: None,
        })
        .await
        .expect("HTTP render_frame live timed");
    let live_timed_bytes = fs::read(&live_timed.output_path).expect("read live timed png");
    assert_ne!(
        live_timed_bytes, ref_before_timed_bytes,
        "mutated live timed video frame must differ from pre-edit baseline"
    );

    let hist_timed = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-video".to_string(),
            target: RenderFrameTarget::Tick { ticks: 0 },
            show_safe_zones: false,
            snapshot_id: Some(pre_snap.snapshot_id.clone()),
        })
        .await
        .expect("HTTP render_frame historical timed");
    let hist_timed_bytes = fs::read(&hist_timed.output_path).expect("read hist timed png");
    assert_eq!(
        hist_timed_bytes, ref_before_timed_bytes,
        "HTTP snapshot-addressed timed render must match historical baseline byte-for-byte"
    );

    // 6. Reject unknown and invalid/traversal snapshot IDs cleanly via BOTH MCP and HTTP.
    for bad_snap in ["snap-999999", "../escape", "dir/snap-1", "bad\0id"] {
        let http_res = client
            .render_frame(&RenderFrameHttpRequest {
                project_dir: project_str.clone(),
                deliverable_id: "deliv-static".to_string(),
                target: RenderFrameTarget::Page { page_index: 0 },
                show_safe_zones: false,
                snapshot_id: Some(bad_snap.to_string()),
            })
            .await;
        assert!(
            http_res.is_err(),
            "HTTP render_frame must reject invalid/unknown snapshot_id `{bad_snap:?}`"
        );

        let (st, resp) = post_mcp_json(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_RENDER_FRAME,
                    "arguments": {
                        "project_dir": project_str,
                        "deliverable_id": "deliv-static",
                        "page_index": 0,
                        "snapshot_id": bad_snap
                    }
                }
            }),
        );
        assert_eq!(st, 200);
        assert_eq!(
            resp["result"]["isError"], true,
            "MCP render_frame must reject invalid/unknown snapshot_id `{bad_snap:?}`"
        );
    }

    // 7. Confirm live zonda.json, active revision, and undo/redo stacks were NEVER mutated!
    let live_snap_after = client
        .snapshot(&canonical_project)
        .await
        .expect("get live snapshot");
    assert_eq!(live_snap_after.revision, rev_before);
    assert!(live_snap_after.can_undo);
    assert!(!live_snap_after.can_redo);
    assert_eq!(
        fs::read(canonical_project.join(PROJECT_FILE_NAME)).expect("zonda.json after"),
        zonda_json_before,
        "snapshot-addressed render_frame must not alter live zonda.json"
    );
    let engine_after = ProjectEngine::open(&canonical_project).expect("reopen ProjectEngine");
    assert_eq!(engine_after.revision(), rev_before);
    assert_eq!(engine_after.undo_len(), undo_len_before);
    assert_eq!(engine_after.redo_len(), redo_len_before);

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn e2e_acp_turn_persists_snapshot_link_diff_summary_and_supports_guarded_undo_turn() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_turn_diff_project(&tmp, "e2e-turn-diff");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let zonda_json_path = canonical_project.join(PROJECT_FILE_NAME);
    let caption_path = canonical_project.join(DOCS_DIR_NAME).join("caption.md");
    let notes_path = canonical_project.join(DOCS_DIR_NAME).join("notes.md");
    let pre_turn_zonda_json = fs::read(&zonda_json_path).expect("read initial zonda.json");
    let pre_turn_caption = fs::read_to_string(&caption_path).expect("read initial caption.md");

    // Author a deterministic mock ACP script that dispatches a Transaction editing a Layer,
    // a Variable, and Copy Docs (modifying caption.md + adding notes.md).
    let tx = Transaction::new(
        "AI turn multi-domain edit",
        vec![
            ProtoCommand::AddLayer {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer: Layer {
                    id: "layer-cta".to_string(),
                    name: "CTA Pill".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 80.0,
                        y: 140.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Text {
                        text: "Try Zonda".to_string(),
                        language: "en".to_string(),
                        style: TextStyle {
                            font_family: "Liberation Sans".to_string(),
                            font_size: 16.0,
                            font_weight: 700,
                            color: ColorRgba::from_u8(56, 189, 248, 255),
                            alignment: TextAlignment::Center,
                            max_width: Some(140.0),
                        },
                    },
                },
                index: None,
            },
            ProtoCommand::SetVariable {
                variable_id: VariableId::new("color.accent").expect("var id"),
                value: VariableValue::Color(ColorRgba::from_u8(16, 185, 129, 255)),
                ext: None,
            },
            ProtoCommand::UpsertCopyDoc {
                path: "docs/caption.md".to_string(),
                content: "# Launch Caption\n\nUpdated during AI turn with CTA.\n".to_string(),
            },
            ProtoCommand::UpsertCopyDoc {
                path: "docs/notes.md".to_string(),
                content: "# AI Turn Notes\n\nAdded by AI turn.\n".to_string(),
            },
        ],
    )
    .expect("construct scripted tx");

    let script_path = tmp.path().join("turn_diff_script.json");
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&json!({
            "steps": [
                {
                    "id": "dispatch-edit",
                    "title": "Apply CTA layer, accent variable, and copy updates",
                    "kind": "edit",
                    "tool": "dispatch_transaction",
                    "arguments": {
                        "project_dir": "$CWD",
                        "transaction": tx
                    }
                }
            ]
        }))
        .expect("serialize script"),
    )
    .expect("write mock script");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let mut ws = client
        .connect_ws(Some(&canonical_project))
        .await
        .expect("connect WS");
    let hello = ws
        .next_message()
        .await
        .expect("hello frame")
        .expect("decode hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let thread_id = "turn-diff-thread";
    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some(thread_id.to_string()),
            title: Some("Turn Diff Review".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.thread.id, thread_id);

    // --- Turn 1 (read-only): MUST NOT persist a mutating TurnSnapshotLink ---
    let ro_turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: thread_id.to_string(),
            prompt: "[mcp-inspect-only] Inspect project".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send read-only prompt");
    let ro_events =
        wait_for_ws_turn_completion(&mut ws, &project_str, thread_id, &ro_turn.turn_id).await;
    assert!(ro_events.iter().any(|e| matches!(
        e,
        AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn
        }
    )));

    let ro_diff: ChatTurnDiffResponse = client
        .chat_turn_diff(&canonical_project, thread_id, &ro_turn.turn_id)
        .await
        .expect("fetch turn-diff for read-only turn");
    assert_eq!(ro_diff.snapshot_link, None);
    assert_eq!(ro_diff.diff_summary, None);

    // Undoing a non-mutating turn must fail cleanly without altering revision.
    let undo_ro = client
        .chat_undo_turn(&canonical_project, thread_id, &ro_turn.turn_id)
        .await;
    assert!(
        undo_ro.is_err(),
        "undo-turn on a read-only turn without snapshot_link must be rejected"
    );

    // --- Turn 2 (mutating): persists snapshot_link + accurate TurnDiffSummary ---
    let edit_turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: thread_id.to_string(),
            prompt: "[mcp-script] Apply CTA layer, accent variable, and copy docs".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send mutating prompt");
    let edit_events =
        wait_for_ws_turn_completion(&mut ws, &project_str, thread_id, &edit_turn.turn_id).await;
    assert!(edit_events.iter().any(|e| matches!(
        e,
        AgentEvent::TurnCompleted {
            stop_reason: StopReason::EndTurn
        }
    )));

    // Verify persisted `.zonda/chats/<thread>.json` directly via ChatStore.
    let store = ChatStore::new(&canonical_project).expect("open ChatStore");
    let persisted = store.load_thread(thread_id).expect("load persisted thread");
    assert_eq!(persisted.turns.len(), 2);
    assert_eq!(persisted.turns[0].snapshot_link, None);
    assert_eq!(persisted.turns[0].diff_summary, None);

    let persisted_edit = &persisted.turns[1];
    let link: TurnSnapshotLink = persisted_edit
        .snapshot_link
        .clone()
        .expect("mutating turn must persist snapshot_link");
    assert!(link.validate().is_ok());
    assert_eq!(link.pre_revision, 0);
    assert!(link.post_revision > link.pre_revision);
    assert_ne!(link.pre_snapshot_id, link.post_snapshot_id);

    let summary: TurnDiffSummary = persisted_edit
        .diff_summary
        .clone()
        .expect("mutating turn must persist diff_summary");
    assert_eq!(summary.layers.added, vec!["layer-cta".to_string()]);
    assert_eq!(summary.variables.modified, vec!["color.accent".to_string()]);
    assert_eq!(summary.copy_docs.added, vec!["docs/notes.md".to_string()]);
    assert_eq!(
        summary.copy_docs.modified,
        vec!["docs/caption.md".to_string()]
    );

    // Verify `POST /v1/chats/turn-diff` returns the exact same metadata.
    let api_diff = client
        .chat_turn_diff(&canonical_project, thread_id, &edit_turn.turn_id)
        .await
        .expect("POST /v1/chats/turn-diff");
    assert_eq!(api_diff.project_dir, project_str);
    assert_eq!(api_diff.thread_id, thread_id);
    assert_eq!(api_diff.turn_id, edit_turn.turn_id);
    assert_eq!(api_diff.snapshot_link, Some(link.clone()));
    assert_eq!(api_diff.diff_summary, Some(summary));

    // Verify rendering pre_snapshot_id vs post_snapshot_id produces distinct before/after PNGs.
    let before_render = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-static".to_string(),
            target: RenderFrameTarget::Page { page_index: 0 },
            show_safe_zones: false,
            snapshot_id: Some(link.pre_snapshot_id.clone()),
        })
        .await
        .expect("render pre_snapshot_id");
    let after_render = client
        .render_frame(&RenderFrameHttpRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-static".to_string(),
            target: RenderFrameTarget::Page { page_index: 0 },
            show_safe_zones: false,
            snapshot_id: Some(link.post_snapshot_id.clone()),
        })
        .await
        .expect("render post_snapshot_id");
    assert_ne!(
        fs::read(&before_render.output_path).expect("read before png"),
        fs::read(&after_render.output_path).expect("read after png"),
        "before and after snapshot renders must visibly differ"
    );

    // --- Active-turn guard: POST /v1/chats/undo-turn MUST reject with HTTP 409 Conflict ---
    let slow_turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: thread_id.to_string(),
            prompt: "[slow] Long running agent work".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("start slow turn");

    // Wait for first WS event proving slow turn is actively in-flight.
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next_message())
            .await
            .expect("slow turn start timeout")
            .expect("ws open")
            .expect("ws decode");
        if matches!(
            msg,
            WsServerMessage::AgentEvent {
                ref turn_id,
                ..
            } if turn_id == &slow_turn.turn_id
        ) {
            break;
        }
    }

    let (conflict_status, _conflict_body) = post_json_raw(
        port,
        "/v1/chats/undo-turn",
        &token,
        &serde_json::to_value(ChatUndoTurnRequest {
            project_dir: project_str.clone(),
            thread_id: thread_id.to_string(),
            turn_id: edit_turn.turn_id.clone(),
        })
        .expect("serialize undo-turn req"),
    );
    assert_eq!(
        conflict_status, 409,
        "POST /v1/chats/undo-turn must return HTTP 409 Conflict while an agent turn is active"
    );
    assert!(
        notes_path.is_file(),
        "blocked undo-turn must not mutate project files"
    );

    // Cancel slow turn and wait for it to settle.
    let _ = client
        .cancel_chat_turn(&canonical_project, thread_id)
        .await
        .expect("cancel slow turn");
    let _ = wait_for_ws_turn_completion(&mut ws, &project_str, thread_id, &slow_turn.turn_id).await;

    // --- Idle 1-click undo-turn restores pre_snapshot_id atomically ---
    let undo_resp = client
        .chat_undo_turn(&canonical_project, thread_id, &edit_turn.turn_id)
        .await
        .expect("POST /v1/chats/undo-turn when idle");
    assert!(undo_resp.revision > link.post_revision);

    assert_eq!(
        fs::read(&zonda_json_path).expect("restored zonda.json"),
        pre_turn_zonda_json,
        "undo-turn must restore zonda.json byte-for-byte to pre_snapshot_id"
    );
    assert_eq!(
        fs::read_to_string(&caption_path).expect("restored caption.md"),
        pre_turn_caption,
        "undo-turn must restore docs/caption.md byte-for-byte"
    );
    assert!(
        !notes_path.exists(),
        "undo-turn must remove docs/notes.md created during the undone turn"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_http_security_on_render_frame_turn_diff_and_undo_turn_endpoints() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_turn_diff_project(&tmp, "adv-http-turn-diff");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let endpoints_and_bodies: [(&str, String); 3] = [
        (
            "/v1/projects/render-frame",
            serde_json::to_string(&RenderFrameHttpRequest {
                project_dir: project_str.clone(),
                deliverable_id: "deliv-static".to_string(),
                target: RenderFrameTarget::Page { page_index: 0 },
                show_safe_zones: false,
                snapshot_id: None,
            })
            .expect("ser render-frame"),
        ),
        (
            "/v1/chats/turn-diff",
            serde_json::to_string(&ChatTurnDiffRequest {
                project_dir: project_str.clone(),
                thread_id: "thread-a".to_string(),
                turn_id: "turn-1".to_string(),
            })
            .expect("ser turn-diff"),
        ),
        (
            "/v1/chats/undo-turn",
            serde_json::to_string(&ChatUndoTurnRequest {
                project_dir: project_str.clone(),
                thread_id: "thread-a".to_string(),
                turn_id: "turn-1".to_string(),
            })
            .expect("ser undo-turn"),
        ),
    ];

    for (path, body) in &endpoints_and_bodies {
        // 1. Missing Authorization header -> 401
        let no_auth = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (st, _, _) = send_raw_http(port, &no_auth);
        assert_eq!(st, 401, "missing bearer token on {path} must return 401");

        // 2. Invalid bearer token -> 401
        let bad_auth = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token-0000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (st, _, _) = send_raw_http(port, &bad_auth);
        assert_eq!(st, 401, "invalid bearer token on {path} must return 401");

        // 3. Foreign Origin -> 403
        let foreign_origin = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (st, _, _) = send_raw_http(port, &foreign_origin);
        assert_eq!(st, 403, "foreign Origin on {path} must return 403");

        // 4. Spoofed Host (DNS rebinding) -> 403
        let spoofed_host = format!(
            "POST {path} HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (st, _, _) = send_raw_http(port, &spoofed_host);
        assert_eq!(st, 403, "spoofed Host on {path} must return 403");
    }

    // 5. Traversal project_dir, thread_id, and snapshot_id -> 400 Bad Request
    let (st_trav_proj, _) = post_json_raw(
        port,
        "/v1/projects/render-frame",
        &token,
        &json!({
            "project_dir": "/tmp/zonda/../../escape",
            "deliverable_id": "deliv-static",
            "target": { "kind": "page", "page_index": 0 },
            "show_safe_zones": false
        }),
    );
    assert_eq!(
        st_trav_proj, 400,
        "traversal project_dir on /v1/projects/render-frame must return 400"
    );

    let (st_trav_snap, _) = post_json_raw(
        port,
        "/v1/projects/render-frame",
        &token,
        &json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-static",
            "target": { "kind": "page", "page_index": 0 },
            "show_safe_zones": false,
            "snapshot_id": "../escape"
        }),
    );
    assert_eq!(
        st_trav_snap, 400,
        "traversal snapshot_id on /v1/projects/render-frame must return 400"
    );

    for chat_path in ["/v1/chats/turn-diff", "/v1/chats/undo-turn"] {
        let (st_trav_proj, _) = post_json_raw(
            port,
            chat_path,
            &token,
            &json!({
                "project_dir": "/tmp/zonda/../../escape",
                "thread_id": "thread-a",
                "turn_id": "turn-1"
            }),
        );
        assert_eq!(
            st_trav_proj, 400,
            "traversal project_dir on {chat_path} must return 400"
        );

        let (st_trav_thread, _) = post_json_raw(
            port,
            chat_path,
            &token,
            &json!({
                "project_dir": project_str,
                "thread_id": "../evil",
                "turn_id": "turn-1"
            }),
        );
        assert_eq!(
            st_trav_thread, 400,
            "traversal thread_id on {chat_path} must return 400"
        );
    }

    daemon.shutdown().await.expect("shutdown daemon");
}
