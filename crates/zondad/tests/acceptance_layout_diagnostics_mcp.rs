//! Frozen acceptance tests for Issue #143 (`zondad` Parley layout diagnostics + MCP parity):
//! - Real Parley-measured `TextOverflow`, `OutOfBounds`, `SafeZoneViolation` (with Platform Preset
//!   `title_safe` / `action_safe`), and `TextShapeCollision` over `POST /v1/mcp`.
//! - Exact parity between `render_frame` (`structuredContent.diagnostics`) and render-free
//!   `inspect_layout_diagnostics` for both static Pages and timed video frames (`Ticks`).
//! - Shrinking / clearing overflowing text via `dispatch_transaction` clears `TextOverflow`.
//! - `inspect_layout_diagnostics` is strictly render-free (writes zero `.zonda/cache/qa/*.png`).
//! - Built-in Design Cheat-Sheet Starter Skill (`design-cheat-sheet`) is injected into ACP session
//!   context (localized for `en` & `es`) and omitted when disabled.
//! - Adversarial MCP security: bearer auth, foreign `Origin`, spoofed `Host`, cross-project
//!   session-scoped token rejection, traversal `deliverable_id`, out-of-range targets, unknown fields.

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
    AgentProfileKind, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
    MCP_TOOL_RENDER_FRAME, McpServerConfig, McpTransport, TurnStatus, find_mock_acp_binary,
};
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME,
    Layer, LayerKind, Page, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D,
    import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    SKILL_ID_DESIGN_CHEAT_SHEET, SkillStateScope, builtin_platform_presets_manifest,
};
use zonda_proto::{Command, LayoutDiagnostic, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, start_daemon};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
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
            .expect("build zonda-mock-acp binary");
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

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, resp_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&resp_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {resp_body}")
    });
    (status, parsed)
}

async fn wait_for_turns(
    client: &DaemonClient,
    project_dir: &Path,
    thread_id: &str,
    expected_turns: usize,
) -> zonda_acp::ChatThread {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let thread = client
            .get_chat_thread(project_dir, thread_id)
            .await
            .expect("load persisted chat thread")
            .thread;
        let complete = thread.turns.len() >= expected_turns
            && thread
                .turns
                .iter()
                .take(expected_turns)
                .all(|turn| turn.status != TurnStatus::Running);
        if complete {
            return thread;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected_turns} completed turn(s) in `{thread_id}`"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Seeds a project exercising all 4 diagnostic categories on static page 0 plus a timed video cut:
/// - Canvas 1080×1080 with applied built-in 1:1 Platform Preset (90% action_safe, 80% title_safe).
/// - `layer-overflow-text`: unbreakable long word inside `max_width: Some(120.0)` -> `TextOverflow`.
/// - `layer-oob-badge`: foreground image centered at `(10, 10)` -> `OutOfBounds` + `ActionSafe`.
/// - `layer-safe-zone-text`: text placed at `(110, 540)` crossing left `title_safe` (`x = 108`) -> `SafeZoneViolation(TitleSafe)`.
/// - `layer-collide-1` & `layer-collide-2`: two overlapping text layers at `(600, 600)` -> `TextShapeCollision`.
/// - `layer-hidden-overflow`: `visible: false` text layer -> must produce ZERO diagnostics.
fn seed_diagnostics_project(tmp: &TempDir, name: &str) -> PathBuf {
    let source_dir = tmp.path().join(format!("{name}-sources"));
    fs::create_dir_all(&source_dir).expect("create source dir");
    let external_image = source_dir.join("quad.png");
    let external_video = source_dir.join("bt709_quads.mp4");
    fs::copy(fixture_quad_path(), &external_image).expect("copy quad fixture");
    fs::copy(fixture_bt709_mp4_path(), &external_video).expect("copy mp4 fixture");

    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Layout Diagnostics Studio", "2026-12-20T10:00:00Z")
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

    project.compositions.insert(
        "comp-diag".to_string(),
        Composition {
            id: "comp-diag".to_string(),
            name: "Diagnostics Square".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(18, 22, 32, 255),
                    layers: vec![
                        Layer {
                            id: "layer-oob-badge".to_string(),
                            name: "Off-Canvas Badge".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 10.0,
                                y: 10.0,
                                scale_x: 10.0,
                                scale_y: 10.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-overflow-text".to_string(),
                            name: "Overflowing Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 540.0,
                                y: 260.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "SUPERLONGUNBREAKABLEHEADLINETHATOVERFLOWSBOX".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 40.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(120.0),
                                },
                            },
                        },
                        Layer {
                            id: "layer-safe-zone-text".to_string(),
                            name: "Title Safe Violator".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 540.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Edge Label".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 36.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 240, 200, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(190.0),
                                },
                            },
                        },
                        Layer {
                            id: "layer-collide-1".to_string(),
                            name: "Collider One".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 640.0,
                                y: 680.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Primary Offer".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 36.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(260.0),
                                },
                            },
                        },
                        Layer {
                            id: "layer-collide-2".to_string(),
                            name: "Collider Two".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 650.0,
                                y: 686.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Secondary Sub".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 32.0,
                                    font_weight: 400,
                                    color: ColorRgba::from_u8(220, 230, 245, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(260.0),
                                },
                            },
                        },
                        Layer {
                            id: "layer-hidden-overflow".to_string(),
                            name: "Hidden Overflow".to_string(),
                            visible: false,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: -200.0,
                                y: -200.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "HIDDENUNBREAKABLEOVERFLOWTEXT".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 48.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(60.0),
                                },
                            },
                        },
                    ],
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-diag".to_string(),
        Deliverable {
            id: "deliv-diag".to_string(),
            name: "Diagnostics Square PNG".to_string(),
            composition_id: "comp-diag".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );

    // Apply built-in 1:1 Platform Preset onto `comp-diag` so title_safe (80%) & action_safe (90%) are active.
    let manifest = builtin_platform_presets_manifest();
    let square = manifest
        .platform_presets
        .iter()
        .find(|p| p.aspect_ratio == "1:1")
        .expect("1:1 preset");
    for cmd in square
        .apply_commands(&manifest.id, "comp-diag")
        .expect("apply preset commands")
    {
        if let Command::SetProjectExt {
            namespace,
            value: Some(val),
        } = cmd
        {
            project.ext.insert(namespace, val);
        }
    }

    // Timed video Deliverable with an off-canvas clip to test `target: { kind: "tick", ticks }`.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Timed Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-oob-video".to_string(),
                            name: "OOB Clip".to_string(),
                            media_id: "media-bt709".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 110.0,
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
            name: "Timed Video".to_string(),
            composition_id: "comp-video".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded diagnostics project");
    canonical_dir
}

#[tokio::test]
async fn parley_layout_diagnostics_detects_overflow_oob_safe_zone_collision_and_matches_render_frame()
{
    let tmp = TempDir::new().expect("tempdir");
    let canonical_project = seed_diagnostics_project(&tmp, "diag-parity");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    // 1. Call render-free `inspect_layout_diagnostics` on static page 0.
    let (status, inspect_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-diag",
                    "target": { "kind": "page", "page_index": 0 }
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        inspect_resp["result"]["isError"], false,
        "inspect_layout_diagnostics failed: {inspect_resp}"
    );

    let inspect_sc = &inspect_resp["result"]["structuredContent"];
    assert_eq!(inspect_sc["deliverable_id"], "deliv-diag");
    assert_eq!(inspect_sc["composition_id"], "comp-diag");
    assert_eq!(inspect_sc["width"], 1080);
    assert_eq!(inspect_sc["height"], 1080);
    assert_eq!(inspect_sc["truncated"], false);

    let inspect_diags: Vec<LayoutDiagnostic> = serde_json::from_value(
        inspect_sc["diagnostics"].clone(),
    )
    .expect("deserialize inspect_layout_diagnostics diagnostics");

    // Verify all 4 diagnostic types are accurately detected using real Parley text shaping.
    assert!(
        inspect_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow {
                layer_id,
                overflow_x_px,
                ..
            } if layer_id == "layer-overflow-text" && *overflow_x_px > 50.0
        )),
        "expected Parley-measured TextOverflow for layer-overflow-text, got: {inspect_diags:?}"
    );
    assert!(
        inspect_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds {
                layer_id,
                overshoot_px,
                ..
            } if layer_id == "layer-oob-badge" && *overshoot_px > 10.0
        )),
        "expected OutOfBounds for layer-oob-badge, got: {inspect_diags:?}"
    );
    assert!(
        inspect_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::SafeZoneViolation {
                layer_id,
                zone_kind: zonda_proto::SafeZoneKind::TitleSafe,
                overlap_px,
            } if layer_id == "layer-safe-zone-text" && *overlap_px > 1.0
        )),
        "expected TitleSafe SafeZoneViolation for layer-safe-zone-text, got: {inspect_diags:?}"
    );
    assert!(
        inspect_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextShapeCollision {
                layer_id,
                other_layer_id,
                overlap_ratio,
                ..
            } if ((layer_id == "layer-collide-1" && other_layer_id == "layer-collide-2")
                || (layer_id == "layer-collide-2" && other_layer_id == "layer-collide-1"))
                && *overlap_ratio >= 0.25
        )),
        "expected TextShapeCollision between layer-collide-1 and layer-collide-2, got: {inspect_diags:?}"
    );
    assert!(
        !inspect_diags
            .iter()
            .any(|d| d.layer_id() == "layer-hidden-overflow"),
        "hidden layer must not emit any diagnostics: {inspect_diags:?}"
    );

    // 2. Verify `inspect_layout_diagnostics` is strictly render-free (no QA cache PNGs created!).
    let qa_cache_dir = canonical_project
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("qa");
    assert!(
        !qa_cache_dir.exists()
            || fs::read_dir(&qa_cache_dir)
                .expect("read qa cache dir")
                .next()
                .is_none(),
        "inspect_layout_diagnostics must be render-free and write zero PNG files under .zonda/cache/qa/"
    );

    // 3. Call `render_frame` on the exact same Deliverable/Page -> must return IDENTICAL `diagnostics`!
    let (status, render_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-diag",
                    "page_index": 0,
                    "show_safe_zones": false
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        render_resp["result"]["isError"], false,
        "render_frame failed: {render_resp}"
    );
    let render_sc = &render_resp["result"]["structuredContent"];
    assert_eq!(
        render_sc["diagnostics"], inspect_sc["diagnostics"],
        "render_frame and inspect_layout_diagnostics must return identical diagnostics for the same static page"
    );

    // 4. Shrink `layer-overflow-text` via `dispatch_transaction` -> `TextOverflow` clears in BOTH tools!
    let fix_tx = Transaction::single(
        "Shrink overflowing headline",
        Command::UpdateLayer {
            composition_id: "comp-diag".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-overflow-text".to_string(),
            name: None,
            opacity: None,
            transform: None,
            content: Some(LayerKind::Text {
                text: "Short".to_string(),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "Liberation Sans".to_string(),
                    font_size: 28.0,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: Some(240.0),
                },
            }),
        },
    )
    .expect("valid fix tx");

    let (status, tx_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": project_str,
                    "transaction": fix_tx
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(tx_resp["result"]["isError"], false, "tx failed: {tx_resp}");

    let (_, inspect_after) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-diag",
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(inspect_after["result"]["isError"], false);
    let after_diags: Vec<LayoutDiagnostic> = serde_json::from_value(
        inspect_after["result"]["structuredContent"]["diagnostics"].clone(),
    )
    .expect("deserialize post-fix diagnostics");
    assert!(
        !after_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow { layer_id, .. } if layer_id == "layer-overflow-text"
        )),
        "shrinking text must clear TextOverflow for layer-overflow-text, got: {after_diags:?}"
    );

    let (_, render_after) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-diag",
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(render_after["result"]["isError"], false);
    assert_eq!(
        render_after["result"]["structuredContent"]["diagnostics"],
        inspect_after["result"]["structuredContent"]["diagnostics"],
        "render_frame and inspect_layout_diagnostics must stay identical after edit"
    );

    // 5. Timed Deliverable at exact zonda-time tick 0: parity between inspect & render_frame!
    let (_, timed_inspect) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-video",
                    "target": { "kind": "tick", "ticks": 0 }
                }
            }
        }),
    );
    assert_eq!(
        timed_inspect["result"]["isError"], false,
        "timed inspect failed: {timed_inspect}"
    );
    let timed_diags: Vec<LayoutDiagnostic> = serde_json::from_value(
        timed_inspect["result"]["structuredContent"]["diagnostics"].clone(),
    )
    .expect("deserialize timed diagnostics");
    assert!(
        timed_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::OutOfBounds { layer_id, .. } if layer_id == "clip-oob-video"
        )),
        "expected OutOfBounds for timed clip-oob-video, got: {timed_diags:?}"
    );

    let (_, timed_render) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-video",
                    "ticks": 0
                }
            }
        }),
    );
    assert_eq!(timed_render["result"]["isError"], false);
    assert_eq!(
        timed_render["result"]["structuredContent"]["diagnostics"],
        timed_inspect["result"]["structuredContent"]["diagnostics"],
        "timed render_frame and inspect_layout_diagnostics must return identical diagnostics"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn design_cheat_sheet_skill_is_injected_into_acp_session_context_and_respects_disable() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (en_dir, _) = init_project_in_dir(
        &projects_dir.join("cheat-en"),
        "Cheat Sheet EN",
        "2026-12-20T10:00:00Z",
    )
    .expect("init en project");
    let (es_dir, mut es_project) = init_project_in_dir(
        &projects_dir.join("cheat-es"),
        "Hoja de Diseño ES",
        "2026-12-20T10:00:00Z",
    )
    .expect("init es project");
    es_project
        .ext
        .insert("zonda.locale".to_string(), json!("es"));
    save_project_dir(&es_dir, &es_project).expect("save es project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let program = mock_bin.to_string_lossy().into_owned();

    // 1. EN project: `design-cheat-sheet` is injected into ACP session context by default.
    let en_str = en_dir.to_string_lossy().into_owned();
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: en_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("cheat-en-thread".to_string()),
            title: Some("EN Cheat Sheet".to_string()),
            program: Some(program.clone()),
            args: None,
        })
        .await
        .expect("start en thread");
    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: en_str.clone(),
            thread_id: "cheat-en-thread".to_string(),
            prompt: "[acp-echo-context]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send en echo");
    let en_thread = wait_for_turns(&client, &en_dir, "cheat-en-thread", 1).await;
    assert_eq!(en_thread.turns[0].status, TurnStatus::Completed);
    let en_echo: Value =
        serde_json::from_str(&en_thread.turns[0].assistant_text).expect("parse en echo");
    let en_skills = en_echo["initial_context"]["skills"]
        .as_array()
        .expect("en skills array");
    let en_cheat = en_skills
        .iter()
        .find(|s| s["id"].as_str() == Some(SKILL_ID_DESIGN_CHEAT_SHEET))
        .unwrap_or_else(|| panic!("design-cheat-sheet missing from EN ACP context: {en_echo}"));
    assert_eq!(en_cheat["source"].as_str(), Some("builtin"));
    let en_body = en_cheat["body"].as_str().expect("en cheat body");
    assert!(en_body.contains("inspect_layout_diagnostics"));
    assert!(en_body.contains("render_frame"));

    // 2. ES project: Spanish localized `design-cheat-sheet` is injected.
    let es_str = es_dir.to_string_lossy().into_owned();
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: es_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("cheat-es-thread".to_string()),
            title: Some("ES Cheat Sheet".to_string()),
            program: Some(program.clone()),
            args: None,
        })
        .await
        .expect("start es thread");
    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: es_str.clone(),
            thread_id: "cheat-es-thread".to_string(),
            prompt: "[acp-echo-context]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send es echo");
    let es_thread = wait_for_turns(&client, &es_dir, "cheat-es-thread", 1).await;
    assert_eq!(es_thread.turns[0].status, TurnStatus::Completed);
    let es_echo: Value =
        serde_json::from_str(&es_thread.turns[0].assistant_text).expect("parse es echo");
    let es_cheat = es_echo["initial_context"]["skills"]
        .as_array()
        .expect("es skills array")
        .iter()
        .find(|s| s["id"].as_str() == Some(SKILL_ID_DESIGN_CHEAT_SHEET))
        .unwrap_or_else(|| panic!("design-cheat-sheet missing from ES ACP context: {es_echo}"));
    assert_eq!(es_cheat["locale"].as_str(), Some("es"));
    assert_ne!(
        es_cheat["body"].as_str(),
        Some(en_body),
        "ES project must receive Spanish localized design-cheat-sheet"
    );

    // 3. Disabling `design-cheat-sheet` per-project removes it from subsequent ACP context.
    let _ = client
        .set_skill_enabled(
            SKILL_ID_DESIGN_CHEAT_SHEET,
            false,
            SkillStateScope::Project,
            Some(&en_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable design-cheat-sheet in EN project");

    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: en_str,
            thread_id: "cheat-en-thread".to_string(),
            prompt: "[acp-echo-context]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send post-disable echo");
    let en_after = wait_for_turns(&client, &en_dir, "cheat-en-thread", 2).await;
    assert_eq!(en_after.turns[1].status, TurnStatus::Completed);
    let after_echo: Value =
        serde_json::from_str(&en_after.turns[1].assistant_text).expect("parse post-disable echo");
    let latest_skills = after_echo["latest_context"]["skills"]
        .as_array()
        .expect("latest skills array");
    assert!(
        !latest_skills
            .iter()
            .any(|s| s["id"].as_str() == Some(SKILL_ID_DESIGN_CHEAT_SHEET)),
        "disabled design-cheat-sheet must be omitted from refreshed ACP context: {after_echo}"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_mcp_inspect_layout_diagnostics_enforces_security_cross_project_and_bounds() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let project_a = seed_diagnostics_project(&tmp, "sec-proj-a");
    let project_b = seed_diagnostics_project(&tmp, "sec-proj-b");
    let proj_a_str = project_a.to_string_lossy().into_owned();
    let proj_b_str = project_b.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Obtain a session-scoped MCP token bound strictly to Project A via mock ACP `[mcp-echo-servers]`.
    let _ = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj_a_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("scope-thread".to_string()),
            title: Some("Scope Check".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start scope thread");
    let _ = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a_str.clone(),
            thread_id: "scope-thread".to_string(),
            prompt: "[mcp-echo-servers]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("echo mcp servers");
    let scope_thread = wait_for_turns(&client, &project_a, "scope-thread", 1).await;
    let servers: Vec<McpServerConfig> =
        serde_json::from_str(&scope_thread.turns[0].assistant_text).expect("parse mcp servers");
    let session_token = servers
        .iter()
        .find_map(|cfg| match &cfg.transport {
            McpTransport::Http { headers, .. } => headers
                .get("Authorization")
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(ToOwned::to_owned),
            McpTransport::Stdio { .. } => None,
        })
        .expect("session Authorization header");

    // Session-scoped token works for Project A (even without explicit project_dir)...
    let (ok_status, ok_resp) = post_mcp_json(
        port,
        &session_token,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "deliverable_id": "deliv-diag",
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(ok_status, 200);
    assert_eq!(ok_resp["result"]["isError"], false, "resp: {ok_resp}");

    // ...but MUST reject cross-project access to Project B!
    let (cross_status, cross_resp) = post_mcp_json(
        port,
        &session_token,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": proj_b_str,
                    "deliverable_id": "deliv-diag",
                    "page_index": 0
                }
            }
        }),
    );
    assert!(
        cross_status == 403 || cross_resp["result"]["isError"] == true || cross_resp.get("error").is_some(),
        "session-scoped token bound to Project A must reject Project B (status={cross_status}, resp={cross_resp})"
    );

    // 2. Malformed, traversal, out-of-range, and unknown-field arguments rejected cleanly.
    let invalid_cases = vec![
        (
            "traversal deliverable_id",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "../escape",
                "page_index": 0
            }),
        ),
        (
            "empty deliverable_id",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "",
                "page_index": 0
            }),
        ),
        (
            "missing deliverable",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "does-not-exist",
                "page_index": 0
            }),
        ),
        (
            "out-of-range page_index",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-diag",
                "page_index": 99
            }),
        ),
        (
            "negative ticks",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-video",
                "ticks": -1
            }),
        ),
        (
            "ticks past duration",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-video",
                "ticks": 705_600_000
            }),
        ),
        (
            "tick target on static deliverable",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-diag",
                "target": { "kind": "tick", "ticks": 0 }
            }),
        ),
        (
            "page target on timed deliverable",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-video",
                "target": { "kind": "page", "page_index": 0 }
            }),
        ),
        (
            "unknown extra argument",
            json!({
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-diag",
                "page_index": 0,
                "unexpected": true
            }),
        ),
    ];

    for (idx, (label, args)) in invalid_cases.into_iter().enumerate() {
        let (status, resp) = post_mcp_json(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": 100 + idx,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                    "arguments": args
                }
            }),
        );
        assert_eq!(status, 200, "case `{label}` must return HTTP 200 JSON-RPC");
        assert_eq!(
            resp["result"]["isError"], true,
            "case `{label}` must return MCP tool error, got: {resp}"
        );
    }

    // 3. Loopback HTTP security guards: missing/invalid token (401), foreign Origin (403), spoofed Host (403).
    let req_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 200,
        "method": "tools/call",
        "params": {
            "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
            "arguments": {
                "project_dir": proj_a_str,
                "deliverable_id": "deliv-diag",
                "page_index": 0
            }
        }
    }))
    .expect("serialize");

    let no_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    assert_eq!(send_raw_http(port, &no_auth).0, 401);

    let wrong_auth = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token-0000\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    assert_eq!(send_raw_http(port, &wrong_auth).0, 401);

    let foreign_origin = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    let (origin_status, _, origin_body) = send_raw_http(port, &foreign_origin);
    assert_eq!(origin_status, 403);
    assert!(
        !origin_body.contains(&token),
        "403 rejection must never echo bearer token"
    );

    let spoofed_host = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    let (host_status, _, _) = send_raw_http(port, &spoofed_host);
    assert!(matches!(host_status, 400 | 403));

    daemon.shutdown().await.expect("shutdown daemon");
}
