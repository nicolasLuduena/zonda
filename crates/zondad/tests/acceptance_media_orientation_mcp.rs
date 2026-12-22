//! Ticket #180: the MCP `render_frame` tool shows a rotated, anamorphic clip upright and at its
//! display aspect ratio. The clip is described in
//! `crates/zonda-media/tests/acceptance_media_orientation_and_cover_art.rs`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::MCP_TOOL_RENDER_FRAME;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Timeline, Track,
    TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_render::decode_png_bytes;
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{DaemonConfig, start_daemon};

fn call_render_frame(port: u16, token: &str, arguments: &Value) -> Value {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": MCP_TOOL_RENDER_FRAME, "arguments": arguments }
    })
    .to_string();
    let request = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set read timeout");
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    let (_, body) = response.split_once("\r\n\r\n").expect("HTTP body");
    serde_json::from_str(body).unwrap_or_else(|err| panic!("{err} in response:\n{response}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_render_frame_shows_rotated_anamorphic_video_in_display_orientation() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj"),
        "Phone Clip",
        "2026-12-22T10:00:00Z",
    )
    .expect("init project");
    let clip = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/media_sar43_rot90.mp4")
        .canonicalize()
        .expect("fixture path");
    let media = smart_media_import(&project_dir, &clip, "media-clip", ImportOptions::default())
        .expect("import clip");
    project.media.insert(media.id.clone(), media);

    let duration = Ticks::from_seconds(1).expect("1 s");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Phone Clip".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 128,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    tracks: vec![Track {
                        id: "track".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip".to_string(),
                            name: "Phone Clip".to_string(),
                            media_id: "media-clip".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 64.0,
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
        "cut".to_string(),
        Deliverable {
            id: "cut".to_string(),
            name: "Cut".to_string(),
            composition_id: "comp".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 128,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&project_dir, &project).expect("save project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start zondad");
    let response = call_render_frame(
        daemon.addr().port(),
        &daemon.discovery().token,
        &json!({
            "project_dir": project_dir.to_string_lossy(),
            "deliverable_id": "cut",
            "ticks": 0
        }),
    );
    daemon.shutdown().await.expect("stop zondad");

    assert_eq!(response["result"]["isError"], false, "{response}");
    let png_path = response["result"]["structuredContent"]["output_path"]
        .as_str()
        .expect("output path");
    let png = decode_png_bytes(&fs::read(png_path).expect("read PNG")).expect("decode PNG");
    assert_eq!((png.width, png.height), (128, 128));

    // The clip is displayed at 48x96, centred: x 40..88, y 16..112.
    for (x, y, expected, what) in [
        (44, 20, [0, 255, 0], "top-left is lime"),
        (83, 20, [255, 255, 0], "top-right is yellow"),
        (44, 107, [255, 0, 0], "bottom-left is red"),
        (83, 107, [0, 0, 255], "bottom-right is blue"),
        (35, 60, [0, 0, 0], "background left of the clip"),
        (92, 60, [0, 0, 0], "background right of the clip"),
        (56, 11, [0, 0, 0], "background above the clip"),
        (56, 116, [0, 0, 0], "background below the clip"),
    ] {
        let rgb = &png.pixels[(y * 128 + x) * 4..][..3];
        assert!(
            rgb.iter()
                .zip(expected)
                .all(|(seen, want): (&u8, u8)| seen.abs_diff(want) <= 40),
            "{what}: pixel ({x}, {y}) is {rgb:?}"
        );
    }
}
