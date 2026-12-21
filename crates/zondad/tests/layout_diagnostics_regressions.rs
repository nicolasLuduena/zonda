//! Focused regression tests for Issue #143 Round 1 review fixes in `zondad`:
//! - `inspect_layout_diagnostics` reports Composition canvas `width`/`height` (matching diagnostic
//!   pixel coordinate space) even when Deliverable output dimensions differ.
//! - Valid `zonda-doc` layer IDs containing spaces (e.g., `"Hero Title"`) succeed in MCP diagnostics.
//! - Missing target argument error names `inspect_layout_diagnostics` rather than `render_frame`.
//! - Timed animated caption tracks with per-word `scale` use Parley ranged caption shaping.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS;
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CAPTION_STYLE_EXT_NAMESPACE,
    CaptionAnimationMode, CaptionEasing, CaptionScaleCurve, CaptionStyle, CaptionTrackStyle, Clip,
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    TextAlignment, TextStyle, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, init_project_in_dir, save_project_dir, save_transcript_asset,
};
use zonda_proto::LayoutDiagnostic;
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{DaemonConfig, start_daemon};

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set timeout");
    stream.write_all(raw.as_bytes()).expect("write request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, resp_body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("HTTP status");
    let parsed: Value = serde_json::from_str(resp_body).expect("JSON body");
    (status, parsed)
}

#[tokio::test]
async fn inspect_layout_diagnostics_reports_canvas_dimensions_spaced_ids_tool_errors_and_animated_captions()
{
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("reg-proj"),
        "Diagnostics Regression Studio",
        "2026-12-20T12:00:00Z",
    )
    .expect("init project");

    // Static composition with 1080x1920 canvas vs 540x960 scaled Deliverable output, plus a valid
    // zonda-doc layer_id containing spaces ("Hero Title").
    project.compositions.insert(
        "comp-scaled".to_string(),
        Composition {
            id: "comp-scaled".to_string(),
            name: "Portrait Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: vec![Layer {
                        id: "Hero Title".to_string(),
                        name: "Hero Title".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 540.0,
                            y: 960.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "SUPERLONGUNBREAKABLEHEROTITLEOVERFLOW".to_string(),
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
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-half".to_string(),
        Deliverable {
            id: "deliv-half".to_string(),
            name: "Half-Res Deliverable".to_string(),
            composition_id: "comp-scaled".to_string(),
            format: ExportFormat::Png,
            width: 540,
            height: 960,
            copy_docs: Vec::new(),
        },
    );

    // Timed composition with a styled animated Caption track whose active word pops to 2.2x scale
    // so it overflows max_width only when per-word scaling is accurately shaped by Parley.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let half_sec = Ticks::new(one_sec.as_i64() / 2);
    let transcript_doc = TranscriptDocument {
        schema_version: 1,
        id: "tx-cap".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Go".to_string(),
                start: Ticks::ZERO,
                end: half_sec,
                confidence_bps: Some(9_900),
            },
            TranscriptWord {
                index: 1,
                text: "SUPERPOPWORD".to_string(),
                start: half_sec,
                end: one_sec,
                confidence_bps: Some(9_900),
            },
        ],
    };
    let transcript_asset =
        save_transcript_asset(&project_dir, &transcript_doc, None).expect("save transcript");
    project
        .transcripts
        .insert(transcript_asset.id.clone(), transcript_asset.clone());

    project.compositions.insert(
        "comp-cap".to_string(),
        Composition {
            id: "comp-cap".to_string(),
            name: "Animated Captions".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-cap".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![
                            Clip {
                                id: "cap-word-1".to_string(),
                                name: "Go".to_string(),
                                media_id: transcript_asset.id.clone(),
                                timeline_in: Ticks::ZERO,
                                duration: half_sec,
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
                            },
                            Clip {
                                id: "cap-word-2".to_string(),
                                name: "SUPERPOPWORD".to_string(),
                                media_id: transcript_asset.id.clone(),
                                timeline_in: half_sec,
                                duration: half_sec,
                                source_in: half_sec,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 540.0,
                                    y: 960.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            },
                        ],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-cap".to_string(),
        Deliverable {
            id: "deliv-cap".to_string(),
            name: "Caption Video".to_string(),
            composition_id: "comp-cap".to_string(),
            format: ExportFormat::Mp4,
            width: 540,
            height: 960,
            copy_docs: Vec::new(),
        },
    );

    let mut caption_ext = AppliedCaptionStylesExt::default();
    let mut comp_tracks = BTreeMap::new();
    comp_tracks.insert(
        "track-cap".to_string(),
        CaptionTrackStyle {
            track_style: Some(AppliedCaptionStyleRef {
                preset_id: None,
                plugin_id: None,
                style: CaptionStyle {
                    mode: CaptionAnimationMode::Pop,
                    font_family: "Liberation Sans".to_string(),
                    font_size: Some(28.0),
                    font_weight: 400,
                    active_font_weight: 900,
                    alignment: TextAlignment::Center,
                    max_width: Some(260.0),
                    max_words_per_line: 6,
                    max_gap_ticks: Some(one_sec),
                    base_color: ColorRgba::from_u8(255, 255, 255, 255),
                    active_color: ColorRgba::from_u8(255, 220, 0, 255),
                    spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
                    scale_curve: CaptionScaleCurve {
                        base_scale: 1.0,
                        peak_scale: 2.2,
                        settle_scale: 2.2,
                        peak_at: 0.25,
                        easing: CaptionEasing::Linear,
                    },
                    background_pill: None,
                    outline: None,
                    shadow: None,
                },
            }),
            clip_styles: BTreeMap::new(),
        },
    );
    caption_ext
        .tracks
        .insert("comp-cap".to_string(), comp_tracks);
    project.ext.insert(
        CAPTION_STYLE_EXT_NAMESPACE.to_string(),
        serde_json::to_value(caption_ext).expect("serialize caption ext"),
    );

    save_project_dir(&project_dir, &project).expect("save regression project");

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
    let proj_str = project_dir.to_string_lossy().into_owned();

    // 1. Static deliverable with 540x960 output reports 1080x1920 canvas dimensions AND accepts "Hero Title".
    let (status, resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": proj_str,
                    "deliverable_id": "deliv-half",
                    "page_index": 0
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(resp["result"]["isError"], false, "resp: {resp}");
    let sc = &resp["result"]["structuredContent"];
    assert_eq!(
        sc["width"], 1080,
        "inspect_layout_diagnostics width must match Composition canvas_width (1080), not Deliverable output_width (540)"
    );
    assert_eq!(
        sc["height"], 1920,
        "inspect_layout_diagnostics height must match Composition canvas_height (1920), not Deliverable output_height (960)"
    );
    let diags: Vec<LayoutDiagnostic> =
        serde_json::from_value(sc["diagnostics"].clone()).expect("parse diags");
    assert!(
        diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow {
                layer_id,
                overflow_x_px,
                ..
            } if layer_id == "Hero Title" && *overflow_x_px > 50.0
        )),
        "expected TextOverflow for spaced layer_id `Hero Title`, got: {diags:?}"
    );

    // 2. Omitting target reports `inspect_layout_diagnostics` in the error message.
    let (status, err_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": proj_str,
                    "deliverable_id": "deliv-half"
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(err_resp["result"]["isError"], true);
    let err_text = err_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("error text");
    assert!(
        err_text.contains(MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS)
            && !err_text.contains("render_frame"),
        "expected inspect_layout_diagnostics tool error, got: {err_text}"
    );

    // 3. Timed animated caption: when small word "Go" is active (tick = 0.25s), "SUPERPOPWORD" is
    //    at 1.0x scale and fits inside max_width=260; when "SUPERPOPWORD" is active (tick = 0.75s)
    //    it pops to 2.2x scale / weight 900 and overflows max_width!
    let early_tick = half_sec.as_i64() / 2;
    let (status, early_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": proj_str,
                    "deliverable_id": "deliv-cap",
                    "ticks": early_tick
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(early_resp["result"]["isError"], false, "early cap resp: {early_resp}");
    let early_diags: Vec<LayoutDiagnostic> = serde_json::from_value(
        early_resp["result"]["structuredContent"]["diagnostics"].clone(),
    )
    .expect("parse early cap diags");
    assert!(
        !early_diags
            .iter()
            .any(|d| matches!(d, LayoutDiagnostic::TextOverflow { .. })),
        "unscaled SUPERPOPWORD at early tick should fit inside max_width=260: {early_diags:?}"
    );

    let active_tick = half_sec.as_i64() + (half_sec.as_i64() / 2);
    let (status, cap_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
                "arguments": {
                    "project_dir": proj_str,
                    "deliverable_id": "deliv-cap",
                    "ticks": active_tick
                }
            }
        }),
    );
    assert_eq!(status, 200);
    assert_eq!(cap_resp["result"]["isError"], false, "cap resp: {cap_resp}");
    let cap_sc = &cap_resp["result"]["structuredContent"];
    assert_eq!(cap_sc["width"], 1080);
    assert_eq!(cap_sc["height"], 1920);
    let cap_diags: Vec<LayoutDiagnostic> =
        serde_json::from_value(cap_sc["diagnostics"].clone()).expect("parse cap diags");
    assert!(
        cap_diags.iter().any(|d| matches!(
            d,
            LayoutDiagnostic::TextOverflow {
                layer_id,
                overflow_x_px,
                ..
            } if layer_id == "cap-word-2" && *overflow_x_px > 50.0
        )),
        "expected Parley per-word 2.2x scaled caption to detect TextOverflow, got: {cap_diags:?}"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
