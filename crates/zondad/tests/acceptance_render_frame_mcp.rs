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
    AgentEvent, AgentProfileKind, MCP_TOOL_RENDER_FRAME, StopReason, find_mock_acp_binary,
};
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, Page, TextAlignment, TextStyle, Timeline, Track,
    TrackKind, Transform2D, eval_deliverable_at, eval_deliverable_pages, import_image_copy,
    init_project_in_dir, resolve_smart_media_path, save_project_dir, sha256_bytes, sha256_file,
};
use zonda_media::{ColorRange, ColorSpace, ImportOptions, decode_frame_at, smart_media_import};
use zonda_plugin::{SafeZoneGuides, builtin_platform_presets_manifest};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, RgbaImageBuffer, SceneRenderer, Yuv420pPlaneData,
    YuvColorRange, YuvColorSpace, compare_rgba_images, decode_png_bytes, yuv_layer_cache_key,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, WsEventStream,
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

fn decode_base64_standard(input: &str) -> Vec<u8> {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 byte: {b}"),
        }
    }
    let bytes = input.as_bytes();
    let (chunks, remainder) = bytes.as_chunks::<4>();
    assert!(remainder.is_empty(), "base64 length must be multiple of 4");
    let mut out = Vec::with_capacity(chunks.len() * 3);
    for chunk in chunks {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]);
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]);
                out.push((c << 6) | d);
            }
        }
    }
    out
}

fn assert_non_blank_image(img: &RgbaImageBuffer, label: &str) {
    assert!(img.width > 0 && img.height > 0, "{label}: empty dimensions");
    let mut first_px = None;
    let mut has_variation = false;
    let mut has_opaque = false;
    let (pixel_chunks, _) = img.pixels.as_chunks::<4>();
    for &px in pixel_chunks {
        if px[3] > 0 {
            has_opaque = true;
        }
        match first_px {
            None => first_px = Some(px),
            Some(first) if first != px => {
                has_variation = true;
                break;
            }
            _ => {}
        }
    }
    assert!(has_opaque, "{label}: rendered PNG must not be fully transparent");
    assert!(
        has_variation,
        "{label}: rendered PNG must not be a single uniform solid/blank color"
    );
}

fn seed_static_and_timed_project(tmp: &TempDir, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let source_dir = tmp.path().join(format!("{name}-sources"));
    fs::create_dir_all(&source_dir).expect("create source dir");
    let external_image = source_dir.join("quad.png");
    let external_video = source_dir.join("bt709_quads.mp4");
    fs::copy(fixture_quad_path(), &external_image).expect("copy quad fixture");
    fs::copy(fixture_bt709_mp4_path(), &external_video).expect("copy mp4 fixture");

    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "AI3 Visual QA Studio", "2026-12-15T10:00:00Z")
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

    // Static multi-page Composition (2 distinct pages: image + text).
    project.compositions.insert(
        "comp-carousel".to_string(),
        Composition {
            id: "comp-carousel".to_string(),
            name: "Carousel Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Cover Slide".to_string(),
                        width: 160,
                        height: 160,
                        background: ColorRgba::from_u8(18, 24, 38, 255),
                        layers: vec![Layer {
                            id: "layer-quad".to_string(),
                            name: "Quad Hero".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 80.0,
                                y: 80.0,
                                scale_x: 10.0,
                                scale_y: 10.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Headline Slide".to_string(),
                        width: 160,
                        height: 160,
                        background: ColorRgba::from_u8(36, 18, 52, 255),
                        layers: vec![
                            Layer {
                                id: "layer-quad-2".to_string(),
                                name: "Badge Quad".to_string(),
                                visible: true,
                                locked: false,
                                opacity: 0.9,
                                transform: Transform2D {
                                    x: 40.0,
                                    y: 40.0,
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
                                    y: 112.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                                content: LayerKind::Text {
                                    text: "Zonda QA".to_string(),
                                    language: "en".to_string(),
                                    style: TextStyle {
                                        font_family: "Liberation Sans".to_string(),
                                        font_size: 20.0,
                                        font_weight: 700,
                                        color: ColorRgba::from_u8(255, 255, 255, 255),
                                        alignment: TextAlignment::Center,
                                        max_width: Some(140.0),
                                    },
                                },
                            },
                        ],
                    },
                ],
            },
        },
    );

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Carousel PNG".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 160,
            copy_docs: Vec::new(),
        },
    );

    // Timed video Composition (128x96, 30fps, 1 second duration).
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
                    background: ColorRgba::from_u8(0, 0, 0, 255),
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

    // Attach built-in 1:1 Platform Preset metadata onto `comp-carousel` ext to verify preset safe-zones.
    let manifest = builtin_platform_presets_manifest();
    let square_preset = manifest
        .platform_presets
        .iter()
        .find(|p| p.aspect_ratio == "1:1")
        .expect("built-in 1:1 preset");
    let preset_cmds = square_preset
        .apply_commands(&manifest.id, "comp-carousel")
        .expect("preset commands");
    for cmd in preset_cmds {
        if let zonda_proto::Command::SetProjectExt {
            namespace,
            value: Some(val),
        } = cmd
        {
            project.ext.insert(namespace, val);
        }
    }

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, external_image, external_video)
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

#[tokio::test]
async fn mcp_render_frame_matches_zonda_render_export_pixel_for_pixel_for_static_pages_timed_ticks_and_safe_zones()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, external_image, external_video) =
        seed_static_and_timed_project(&tmp, "qa-parity-proj");
    let project_str = canonical_project.to_string_lossy().into_owned();
    let qa_cache_root = canonical_project
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("qa");

    let img_sha_before = sha256_file(&external_image).expect("image sha before");
    let vid_sha_before = sha256_file(&external_video).expect("video sha before");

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

    // 1. Static Deliverable page 0 (clean) and page 1 (clean + safe zones).
    let (status, page0_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-static",
                    "target": { "kind": "page", "page_index": 0 },
                    "show_safe_zones": false
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(page0_resp["result"]["isError"], false, "resp: {page0_resp}");

    let page0_sc = &page0_resp["result"]["structuredContent"];
    assert_eq!(page0_sc["deliverable_id"], "deliv-static");
    assert_eq!(page0_sc["composition_id"], "comp-carousel");
    assert_eq!(page0_sc["width"], 160);
    assert_eq!(page0_sc["height"], 160);
    assert_eq!(page0_sc["show_safe_zones"], false);
    assert_eq!(page0_sc["mime_type"], "image/png");

    let page0_rel = page0_sc["relative_path"].as_str().expect("relative_path");
    assert!(
        page0_rel.starts_with(".zonda/cache/qa/") && page0_rel.ends_with(".png"),
        "expected PNG under .zonda/cache/qa/, got `{page0_rel}`"
    );
    let page0_path = PathBuf::from(page0_sc["output_path"].as_str().expect("output_path"));
    assert!(
        page0_path.starts_with(&qa_cache_root) && page0_path.is_file(),
        "output PNG must live strictly inside .zonda/cache/qa/"
    );

    // Verify MCP image content block matches the exact PNG bytes written to disk.
    let page0_disk_bytes = fs::read(&page0_path).expect("read page0 png");
    assert_eq!(
        page0_sc["sha256"].as_str().expect("sha256"),
        sha256_bytes(&page0_disk_bytes)
    );
    let page0_content = page0_resp["result"]["content"]
        .as_array()
        .expect("content array");
    let page0_img_block = page0_content
        .iter()
        .find(|item| item.get("type").and_then(Value::as_str) == Some("image"))
        .expect("render_frame must return an MCP image content block");
    assert_eq!(page0_img_block["mimeType"], "image/png");
    let page0_inline_bytes =
        decode_base64_standard(page0_img_block["data"].as_str().expect("base64 data"));
    assert_eq!(
        page0_inline_bytes, page0_disk_bytes,
        "MCP inline image bytes must match cached PNG file byte-for-byte"
    );

    let page0_rgba = decode_png_bytes(&page0_disk_bytes).expect("decode page0 png");
    assert_non_blank_image(&page0_rgba, "static page 0");

    // Static page 1 (using flat `page_index` shorthand) without and with safe zones.
    let (status, page1_clean_resp) = post_mcp_json(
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
                    "deliverable_id": "deliv-static",
                    "page_index": 1,
                    "show_safe_zones": false
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        page1_clean_resp["result"]["isError"], false,
        "resp: {page1_clean_resp}"
    );
    let page1_clean_path = PathBuf::from(
        page1_clean_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("page1 clean path"),
    );
    let page1_clean_bytes = fs::read(&page1_clean_path).expect("read page1 clean png");
    let page1_clean_rgba = decode_png_bytes(&page1_clean_bytes).expect("decode page1 clean");
    assert_non_blank_image(&page1_clean_rgba, "static page 1 clean");
    assert_ne!(
        page0_disk_bytes, page1_clean_bytes,
        "page 0 and page 1 must render distinct images"
    );

    let (status, page1_guides_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": project_str,
                    "deliverable_id": "deliv-static",
                    "page_index": 1,
                    "show_safe_zones": true
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(
        page1_guides_resp["result"]["isError"], false,
        "resp: {page1_guides_resp}"
    );
    assert_eq!(
        page1_guides_resp["result"]["structuredContent"]["show_safe_zones"],
        true
    );
    let page1_guides_path = PathBuf::from(
        page1_guides_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("page1 guides path"),
    );
    let page1_guides_bytes = fs::read(&page1_guides_path).expect("read page1 guides png");
    let page1_guides_rgba = decode_png_bytes(&page1_guides_bytes).expect("decode page1 guides");
    assert_ne!(
        page1_clean_bytes, page1_guides_bytes,
        "show_safe_zones: true must overlay visible safe-zone guides onto the PNG"
    );

    // 2. Direct zonda-render headless export parity check for static pages (exact pixel equality!).
    let (_, project) = zonda_doc::load_project_dir(&canonical_project).expect("load project");
    let scenes = eval_deliverable_pages(&project, "deliv-static").expect("eval static pages");
    let gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let export_report = gpu
        .export_scenes(
            &mut renderer,
            &canonical_project,
            &scenes,
            ExportFormat::Png,
            "parity_static",
        )
        .expect("export static pages png");
    let exported_page0_bytes =
        fs::read(&export_report.output_paths[0]).expect("read exported page 0 png");
    let exported_page1_bytes =
        fs::read(&export_report.output_paths[1]).expect("read exported page 1 png");
    assert_eq!(
        page0_disk_bytes, exported_page0_bytes,
        "render_frame page 0 PNG must match zonda-render export PNG byte-for-byte"
    );
    assert_eq!(
        page1_clean_bytes, exported_page1_bytes,
        "render_frame page 1 PNG must match zonda-render export PNG byte-for-byte"
    );
    assert_eq!(
        compare_rgba_images(&page0_rgba, &export_report.rendered_pages[0])
            .expect("compare page 0")
            .max_channel_delta,
        0
    );
    assert_eq!(
        compare_rgba_images(&page1_clean_rgba, &export_report.rendered_pages[1])
            .expect("compare page 1")
            .max_channel_delta,
        0
    );

    // Verify safe-zone parity against OffscreenGpu::export_scene_png_with_guides.
    let standard = SafeZoneGuides::standard_90_80();
    let guides_cfg = GuideOverlayConfig::safe_zones(
        standard.action_safe.as_array(),
        standard.title_safe.as_array(),
    );
    let ref_guides_rgba = gpu
        .export_scene_png_with_guides(
            &mut renderer,
            &canonical_project,
            &scenes[1],
            Path::new("parity_static_page1_guides.png"),
            Some(&guides_cfg),
        )
        .expect("export page 1 with guides");
    assert_eq!(
        compare_rgba_images(&page1_guides_rgba, &ref_guides_rgba)
            .expect("compare page 1 guides")
            .max_channel_delta,
        0,
        "render_frame with show_safe_zones must match zonda-render guides export pixel-for-pixel"
    );

    // 3. Timed video Deliverable at exact zonda-time ticks (0 and 352_800_000) + pixel parity.
    let mut timed_pngs = Vec::new();
    for (rpc_id, tick) in [(4_u64, 0_i64), (5_u64, 352_800_000_i64)] {
        let (status, resp) = post_mcp_json(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_RENDER_FRAME,
                    "arguments": {
                        "project_dir": project_str,
                        "deliverable_id": "deliv-video",
                        "target": { "kind": "tick", "ticks": tick },
                        "show_safe_zones": false
                    }
                }
            }),
        );
        assert_eq!(status, 200);
        assert_eq!(resp["result"]["isError"], false, "resp: {resp}");
        let sc = &resp["result"]["structuredContent"];
        assert_eq!(sc["width"], 128);
        assert_eq!(sc["height"], 96);
        let out_path = PathBuf::from(sc["output_path"].as_str().expect("video out path"));
        assert!(out_path.starts_with(&qa_cache_root) && out_path.is_file());
        let mcp_png_bytes = fs::read(&out_path).expect("read timed png");
        let mcp_rgba = decode_png_bytes(&mcp_png_bytes).expect("decode timed png");
        assert_non_blank_image(&mcp_rgba, &format!("timed tick {tick}"));

        // Compute direct zonda-render headless reference export for the same exact tick.
        let frame = eval_deliverable_at(&project, "deliv-video", Ticks::new(tick))
            .expect("eval timed deliverable");
        let mut ref_renderer = SceneRenderer::new();
        ref_renderer.ensure_device(gpu.device_key(), gpu.device());
        for layer in &frame.layers {
            if let EvaluatedLayer::Video(vlayer) = layer {
                let media = project.media.get(&vlayer.media_id).expect("video media");
                let src = resolve_smart_media_path(&canonical_project, media).expect("media path");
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
                ref_renderer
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
        let ref_rel = format!("parity_timed_{tick}.png");
        let ref_rgba = gpu
            .export_frame_png(
                &mut ref_renderer,
                &canonical_project,
                &frame,
                Path::new(&ref_rel),
            )
            .expect("export ref timed frame");
        let ref_bytes =
            fs::read(canonical_project.join("exports").join(&ref_rel)).expect("read ref timed png");

        assert_eq!(
            mcp_png_bytes, ref_bytes,
            "render_frame timed tick {tick} PNG must match zonda-render export byte-for-byte"
        );
        assert_eq!(
            compare_rgba_images(&mcp_rgba, &ref_rgba)
                .expect("compare timed frame")
                .max_channel_delta,
            0,
            "render_frame timed tick {tick} must match zonda-render export pixel-for-pixel"
        );
        timed_pngs.push(mcp_png_bytes);
    }
    assert_ne!(
        timed_pngs[0], timed_pngs[1],
        "distinct video ticks must render distinct frames"
    );

    // Source media files must remain strictly untouched.
    assert_eq!(
        sha256_file(&external_image).expect("image sha after"),
        img_sha_before
    );
    assert_eq!(
        sha256_file(&external_video).expect("video sha after"),
        vid_sha_before
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn e2e_mock_acp_agent_calls_render_frame_for_static_page_and_timed_video_tick() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, _, _) = seed_static_and_timed_project(&tmp, "e2e-mock-qa");
    let project_str = canonical_project.to_string_lossy().into_owned();
    let qa_cache_root = canonical_project
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("qa");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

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

    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("ai3-qa-thread".to_string()),
            title: Some("AI3 Visual QA Turn".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.thread.id, "ai3-qa-thread");

    let turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: "ai3-qa-thread".to_string(),
            prompt: "[mcp-render-frame] Render static page 1 and timed tick 352800000".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send render-frame prompt");

    let events =
        wait_for_ws_turn_completion(&mut ws, &project_str, "ai3-qa-thread", &turn.turn_id).await;
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "mock ACP render_frame turn must complete cleanly, got: {events:?}"
    );

    // Collect rendered output paths reported by the mock ACP agent's completed tool steps.
    let mut rendered_paths: Vec<PathBuf> = Vec::new();
    for ev in &events {
        if let AgentEvent::ToolCallUpdate(update) = ev
            && let Some(raw_out) = &update.raw_output
            && let Some(arr) = raw_out.get("renders").and_then(Value::as_array)
        {
            for item in arr {
                let path = PathBuf::from(item["output_path"].as_str().expect("output_path"));
                assert_eq!(item["mime_type"], "image/png");
                assert_eq!(item["has_image_content"], true);
                rendered_paths.push(path);
            }
        }
    }

    assert_eq!(
        rendered_paths.len(),
        2,
        "mock ACP agent must render both the static Composition page and timed video Composition tick; events: {events:?}"
    );

    let mut decoded_images = Vec::new();
    for path in &rendered_paths {
        assert!(
            path.starts_with(&qa_cache_root) && path.is_file(),
            "QA PNG `{}` must reside strictly under `{}`",
            path.display(),
            qa_cache_root.display()
        );
        let bytes = fs::read(path).expect("read cached QA PNG");
        let rgba = decode_png_bytes(&bytes).expect("decode cached QA PNG");
        assert_non_blank_image(&rgba, &path.display().to_string());
        decoded_images.push(rgba);
    }
    assert_eq!((decoded_images[0].width, decoded_images[0].height), (160, 160));
    assert_eq!((decoded_images[1].width, decoded_images[1].height), (128, 96));

    // Read-only QA turns must not create spurious Time Travel Snapshots.
    let snaps = client
        .list_time_travel_snapshots(&canonical_project)
        .await
        .expect("list snapshots");
    assert!(
        snaps.snapshots.is_empty(),
        "render_frame visual QA turn must not create Time Travel Snapshots"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_render_frame_rejects_invalid_ids_out_of_range_targets_traversals_and_symlink_escapes()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let (canonical_project, _, _) = seed_static_and_timed_project(&tmp, "adv-render-frame");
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

    let invalid_cases: Vec<(&str, Value)> = vec![
        (
            "unknown deliverable_id",
            json!({
                "project_dir": project_str,
                "deliverable_id": "does-not-exist",
                "page_index": 0
            }),
        ),
        (
            "empty deliverable_id",
            json!({
                "project_dir": project_str,
                "deliverable_id": "",
                "page_index": 0
            }),
        ),
        (
            "path-traversing deliverable_id",
            json!({
                "project_dir": project_str,
                "deliverable_id": "../../etc/passwd",
                "page_index": 0
            }),
        ),
        (
            "path-traversing project_dir",
            json!({
                "project_dir": format!("{project_str}/../outside"),
                "deliverable_id": "deliv-static",
                "page_index": 0
            }),
        ),
        (
            "out-of-range page_index",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
                "page_index": 99
            }),
        ),
        (
            "negative page_index",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
                "page_index": -1
            }),
        ),
        (
            "negative ticks",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-video",
                "ticks": -1
            }),
        ),
        (
            "ticks equal to duration (out of half-open [0, duration))",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-video",
                "ticks": 705_600_000
            }),
        ),
        (
            "ticks past duration",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-video",
                "ticks": 9_999_999_999_i64
            }),
        ),
        (
            "floating-point ticks rejected (exact zonda-time only)",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-video",
                "ticks": 12.5
            }),
        ),
        (
            "tick target on static deliverable",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
                "target": { "kind": "tick", "ticks": 0 }
            }),
        ),
        (
            "page target on timed deliverable",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-video",
                "target": { "kind": "page", "page_index": 0 }
            }),
        ),
        (
            "missing target altogether",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static"
            }),
        ),
        (
            "conflicting page_index and ticks",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
                "page_index": 0,
                "ticks": 0
            }),
        ),
        (
            "unknown argument key",
            json!({
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
                "page_index": 0,
                "out_path": "/tmp/escape.png"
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
                    "name": MCP_TOOL_RENDER_FRAME,
                    "arguments": args
                }
            }),
        );
        assert_eq!(status, 200, "case `{label}` must return HTTP 200 JSON-RPC");
        assert_eq!(
            resp["result"]["isError"], true,
            "case `{label}` must return structured MCP tool error, got: {resp}"
        );
    }

    // Adversarial symlink escape: replace `<project>/.zonda/cache/qa` with a symlink outside project.
    #[cfg(unix)]
    {
        let outside_dir = tmp.path().join("outside-qa-escape");
        fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let cache_dir = canonical_project.join(INTERNALS_DIR_NAME).join("cache");
        fs::create_dir_all(&cache_dir).expect("mkdir .zonda/cache");
        std::os::unix::fs::symlink(&outside_dir, cache_dir.join("qa"))
            .expect("create symlink escape");

        let (status, resp) = post_mcp_json(
            port,
            &token,
            &json!({
                "jsonrpc": "2.0",
                "id": 500,
                "method": "tools/call",
                "params": {
                    "name": MCP_TOOL_RENDER_FRAME,
                    "arguments": {
                        "project_dir": project_str,
                        "deliverable_id": "deliv-static",
                        "page_index": 0
                    }
                }
            }),
        );
        assert_eq!(status, 200);
        assert_eq!(
            resp["result"]["isError"], true,
            "symlinked .zonda/cache/qa escaping project root must be rejected, got: {resp}"
        );
        assert!(
            fs::read_dir(&outside_dir)
                .expect("read outside dir")
                .next()
                .is_none(),
            "no PNG files may be written through a symlink outside .zonda/cache/qa"
        );
    }

    // Adversarial localhost security on render_frame: missing token (401), foreign Origin (403), spoofed Host (403).
    let req_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 600,
        "method": "tools/call",
        "params": {
            "name": MCP_TOOL_RENDER_FRAME,
            "arguments": {
                "project_dir": project_str,
                "deliverable_id": "deliv-static",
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

    let foreign_origin = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    assert_eq!(send_raw_http(port, &foreign_origin).0, 403);

    let spoofed_host = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
        req_body.len()
    );
    assert_eq!(send_raw_http(port, &spoofed_host).0, 403);

    daemon.shutdown().await.expect("shutdown daemon");
}
