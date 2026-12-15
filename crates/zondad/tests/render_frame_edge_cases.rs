use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::MCP_TOOL_RENDER_FRAME;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat,
    INTERNALS_DIR_NAME, Layer, LayerKind, Page, Timeline, Track, TrackKind, Transform2D,
    eval_deliverable_at, eval_deliverable_pages, import_image_copy, init_project_in_dir,
    resolve_smart_media_path, save_project_dir,
};
use zonda_media::{ColorRange, ColorSpace, ImportOptions, decode_frame_at, smart_media_import};
use zonda_plugin::{
    ExportDefaults, NormalizedRect, PlatformPreset, SafeZoneGuides,
};
use zonda_proto::{Command as ProtoCommand, Transaction};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, SceneRenderer, Yuv420pPlaneData, YuvColorRange,
    YuvColorSpace, compare_rgba_images, decode_png_bytes, yuv_layer_cache_key,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{DaemonClient, DaemonConfig, start_daemon};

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

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set read timeout");
    stream.write_all(raw.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, resp_body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("HTTP status");
    let parsed: Value = serde_json::from_str(resp_body).expect("JSON body");
    (status, parsed)
}

#[tokio::test]
async fn render_frame_honors_custom_preset_safe_zones_timed_safe_zones_and_post_tx_rerender() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("edge-qa-proj");

    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Edge QA", "2026-12-15T10:00:00Z").expect("init");
    let img_media = import_image_copy(&canonical_dir, &fixture_quad_path(), "media-quad", None)
        .expect("import image");
    project.media.insert(img_media.id.clone(), img_media);
    let vid_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4_path(),
        "media-vid",
        ImportOptions {
            asset_file_name: None,
            is_ai_generated: false,
        },
    )
    .expect("import video");
    project.media.insert(vid_media.id.clone(), vid_media);

    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 160,
                    height: 160,
                    background: ColorRgba::from_u8(20, 20, 28, 255),
                    layers: vec![Layer {
                        id: "layer-1".to_string(),
                        name: "Hero".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 80.0,
                            y: 80.0,
                            scale_x: 8.0,
                            scale_y: 8.0,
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
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Static PNG".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 160,
            height: 160,
            copy_docs: Vec::new(),
        },
    );

    // Apply custom non-standard safe-zone rectangles onto `comp-static`.
    let custom_zones = SafeZoneGuides {
        action_safe: NormalizedRect {
            x: 0.15,
            y: 0.15,
            width: 0.70,
            height: 0.70,
        },
        title_safe: NormalizedRect {
            x: 0.25,
            y: 0.25,
            width: 0.50,
            height: 0.50,
        },
    };
    let custom_preset = PlatformPreset {
        id: "custom-qa-square".to_string(),
        name: "Custom QA Square".to_string(),
        aspect_ratio: "1:1".to_string(),
        width: 160,
        height: 160,
        platforms: vec!["QA".to_string()],
        export_defaults: ExportDefaults {
            format: ExportFormat::Png,
            frame_rate: FrameRate::FPS_30,
        },
        safe_zones: custom_zones,
    };
    for cmd in custom_preset
        .apply_commands("custom-plugin", "comp-static")
        .expect("preset commands")
    {
        if let ProtoCommand::SetProjectExt {
            namespace,
            value: Some(val),
        } = cmd
        {
            project.ext.insert(namespace, val);
        }
    }

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "V1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Quads".to_string(),
                            media_id: "media-vid".to_string(),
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
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Timed Cut".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    let project_str = canonical_dir.to_string_lossy().into_owned();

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

    // 1. Custom Platform Preset safe zones match OffscreenGpu::export_scene_png_with_guides pixel-for-pixel.
    let (status, custom_resp) = post_mcp_json(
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
                    "target": { "page_index": 0 },
                    "show_safe_zones": true
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(custom_resp["result"]["isError"], false);
    let custom_path = PathBuf::from(
        custom_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("custom path"),
    );
    let custom_rgba = decode_png_bytes(&fs::read(&custom_path).expect("read custom png"))
        .expect("decode custom png");

    let gpu = OffscreenGpu::new().expect("gpu");
    let mut renderer = SceneRenderer::new();
    let scenes = eval_deliverable_pages(&project, "deliv-static").expect("eval static");
    let custom_guides = GuideOverlayConfig::safe_zones(
        custom_zones.action_safe.as_array(),
        custom_zones.title_safe.as_array(),
    );
    let ref_custom_rgba = gpu
        .export_scene_png_with_guides(
            &mut renderer,
            &canonical_dir,
            &scenes[0],
            Path::new("ref_custom_guides.png"),
            Some(&custom_guides),
        )
        .expect("export ref custom guides");
    assert_eq!(
        compare_rgba_images(&custom_rgba, &ref_custom_rgba)
            .expect("compare custom guides")
            .max_channel_delta,
        0,
        "custom Platform Preset safe zones must match zonda-render pixel-for-pixel"
    );

    // 2. Timed video Deliverable with show_safe_zones=true (falls back to standard 90%/80%).
    let (status, timed_guides_resp) = post_mcp_json(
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
                    "deliverable_id": "deliv-timed",
                    "ticks": 588_000_000_i64,
                    "show_safe_zones": true
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(timed_guides_resp["result"]["isError"], false);
    let timed_guides_path = PathBuf::from(
        timed_guides_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("timed guides path"),
    );
    let timed_guides_rgba =
        decode_png_bytes(&fs::read(&timed_guides_path).expect("read timed guides png"))
            .expect("decode timed guides png");

    let frame = eval_deliverable_at(&project, "deliv-timed", Ticks::new(588_000_000))
        .expect("eval timed");
    let mut vid_renderer = SceneRenderer::new();
    vid_renderer.ensure_device(gpu.device_key(), gpu.device());
    for layer in &frame.layers {
        if let EvaluatedLayer::Video(vlayer) = layer {
            let media = project.media.get(&vlayer.media_id).expect("media");
            let src = resolve_smart_media_path(&canonical_dir, media).expect("path");
            let decoded = decode_frame_at(&src, vlayer.source_time).expect("decode");
            let cs = match decoded.color_space {
                ColorSpace::Bt709 => YuvColorSpace::Bt709,
                ColorSpace::Bt601 => YuvColorSpace::Bt601,
            };
            let cr = match decoded.color_range {
                ColorRange::Limited => YuvColorRange::Limited,
                ColorRange::Full => YuvColorRange::Full,
            };
            let key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
            vid_renderer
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
    let std_zones = SafeZoneGuides::standard_90_80();
    let std_guides = GuideOverlayConfig::safe_zones(
        std_zones.action_safe.as_array(),
        std_zones.title_safe.as_array(),
    );
    let ref_timed_guides = gpu
        .export_frame_png_with_guides(
            &mut vid_renderer,
            &canonical_dir,
            &frame,
            Path::new("ref_timed_guides.png"),
            Some(&std_guides),
        )
        .expect("export ref timed guides");
    assert_eq!(
        compare_rgba_images(&timed_guides_rgba, &ref_timed_guides)
            .expect("compare timed guides")
            .max_channel_delta,
        0
    );

    // 3. Consecutive render -> Transaction edit -> re-render creates distinct files and reflects edits.
    let (status, before_resp) = post_mcp_json(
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
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(before_resp["result"]["isError"], false);
    let before_path = PathBuf::from(
        before_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("before path"),
    );
    let before_bytes = fs::read(&before_path).expect("read before png");

    // Mutate layer visibility via DaemonClient Transaction.
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let tx = Transaction::single(
        "Hide hero layer",
        ProtoCommand::SetLayerVisibility {
            composition_id: "comp-static".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-1".to_string(),
            visible: false,
        },
    )
    .expect("valid tx");
    let _ = client.dispatch_tx(&canonical_dir, tx).await.expect("dispatch tx");

    let (status, after_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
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
    assert_eq!(after_resp["result"]["isError"], false);
    let after_path = PathBuf::from(
        after_resp["result"]["structuredContent"]["output_path"]
            .as_str()
            .expect("after path"),
    );
    let after_bytes = fs::read(&after_path).expect("read after png");

    assert_ne!(
        before_path, after_path,
        "consecutive QA renders must not overwrite prior cached QA PNGs"
    );
    assert!(before_path.is_file(), "prior cached QA PNG must remain intact");
    assert_ne!(
        before_bytes, after_bytes,
        "post-Transaction render_frame must reflect committed edits immediately"
    );

    daemon.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn render_frame_rejects_symlinked_cache_parent_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("symlink-cache-proj");

    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Symlink Cache", "2026-12-15T10:00:00Z").expect("init");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "D1".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");

    let outside = tmp.path().join("outside-cache-target");
    fs::create_dir_all(&outside).expect("mkdir outside");
    let internals = canonical_dir.join(INTERNALS_DIR_NAME);
    fs::create_dir_all(&internals).expect("mkdir .zonda");
    std::os::unix::fs::symlink(&outside, internals.join("cache")).expect("symlink .zonda/cache");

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

    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": canonical_dir.to_string_lossy(),
                    "deliverable_id": "deliv-1",
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], true);
    assert!(
        fs::read_dir(&outside).expect("read outside").next().is_none(),
        "symlinked .zonda/cache must not allow writing outside project root"
    );

    daemon.shutdown().await.expect("shutdown");
}
