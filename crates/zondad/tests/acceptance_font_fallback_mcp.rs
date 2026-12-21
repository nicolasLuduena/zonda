//! Frozen acceptance tests for Issue #169 (`font_fallback` diagnostics and Project fonts over MCP):
//! - `render_frame` and `inspect_layout_diagnostics` report the same `font_fallback` findings for
//!   every unresolved family (literal, Variable-bound, and caption style) and none for resolved ones.
//! - An imported font resolves by family name, drives both pixels and layout measurement, and stops
//!   resolving when its import is undone.
//! - Projects served by one daemon never see each other's fonts.
//! - A missing, altered, or forged font asset yields `font_fallback`, never a panic or silent use.
//! - Untrusted font sources are rejected without a Project mutation or a leftover asset.
//! - Every built-in Brand Kit typography token resolves without fallback.
//!
//! Every printable character of the fixture fonts is a solid 1 em wide rectangle. The two
//! `Zonda Fixture Block` files share a family name but are 0.7 em and 0.1 em tall.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    MCP_TOOL_EXPORT_START, MCP_TOOL_EXPORT_STATUS, MCP_TOOL_IMPORT_MEDIA,
    MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, MCP_TOOL_RENDER_FRAME, MCP_TOOL_UNDO,
};
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CaptionAnimationMode, CaptionEasing,
    CaptionScaleCurve, CaptionStyle, CaptionTrackStyle, Clip, ColorRgba, Composition,
    CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, LayerProperty, Page,
    TextAlignment, TextStyle, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, Variable, VariableId, VariableValue, init_project_in_dir, load_project_dir,
    save_project_dir, save_transcript_asset, sha256_file, write_caption_styles_ext,
};
use zonda_plugin::{brand_kit_font_variable_id, builtin_brand_kit_manifests};
use zonda_proto::{Command, MAX_LAYOUT_DIAGNOSTICS, Transaction, command_json_schema};
use zonda_render::{RgbaImageBuffer, decode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{DaemonClient, DaemonConfig, RunningDaemon, start_daemon};

const BLOCK_FAMILY: &str = "Zonda Fixture Block";
const BLOCK_TTF: &str = "zonda-fixture-block.ttf";
const BLOCK_ALT_TTF: &str = "zonda-fixture-block-alt.ttf";
const UNKNOWN_FAMILY: &str = "Zonda No Such Family";
const FALLBACK_FAMILY: &str = "Liberation Sans";
const COMPOSITION: &str = "comp-1";
const DELIVERABLE: &str = "deliv-1";
const PAGE: &str = "page-1";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .join("tests")
        .join("fixtures")
}

fn font_fixture(name: &str) -> PathBuf {
    fixtures_dir().join("fonts").join(name)
}

fn text_layer(id: &str, text: &str, font_family: &str, y: f32) -> Layer {
    Layer {
        id: id.to_string(),
        name: id.to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: Transform2D {
            x: 320.0,
            y,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        content: LayerKind::Text {
            text: text.to_string(),
            language: "en".to_string(),
            style: TextStyle {
                font_family: font_family.to_string(),
                font_size: 100.0,
                font_weight: 400,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment: TextAlignment::Left,
                max_width: None,
            },
        },
    }
}

fn deliverable(format: ExportFormat, width: u32, height: u32) -> Deliverable {
    Deliverable {
        id: DELIVERABLE.to_string(),
        name: "Deliverable".to_string(),
        composition_id: COMPOSITION.to_string(),
        format,
        width,
        height,
        copy_docs: Vec::new(),
    }
}

/// Creates a Project with one 640x200 black page holding `layers`.
fn seed_project(tmp: &TempDir, name: &str, layers: Vec<Layer>) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join(name), "Fonts", "2026-12-21T10:00:00Z")
            .expect("init project");
    project.compositions.insert(
        COMPOSITION.to_string(),
        Composition {
            id: COMPOSITION.to_string(),
            name: "Page".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: PAGE.to_string(),
                    name: "Page".to_string(),
                    width: 640,
                    height: 200,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers,
                }],
            },
        },
    );
    project.deliverables.insert(
        DELIVERABLE.to_string(),
        deliverable(ExportFormat::Png, 640, 200),
    );
    save_project_dir(&dir, &project).expect("save project");
    dir
}

struct Studio {
    handle: RunningDaemon,
    config_dir: PathBuf,
}

/// `render_frame` and `inspect_layout_diagnostics` results for one frame.
struct Frame {
    diagnostics: Vec<Value>,
    image: RgbaImageBuffer,
}

impl Studio {
    async fn start(tmp: &TempDir) -> Self {
        let config_dir = tmp.path().join("cfg");
        let handle = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: tmp.path().join("rt"),
            config_dir: Some(config_dir.clone()),
            projects_dir: Some(tmp.path().join("projects")),
        })
        .await
        .expect("start zondad");
        Self { handle, config_dir }
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::from_discovery(self.handle.discovery().clone())
    }

    /// Calls one MCP tool and returns `Err(response)` for JSON-RPC and tool errors.
    fn call(&self, tool: &str, dir: &Path, mut arguments: Value) -> Result<Value, Value> {
        arguments["project_dir"] = json!(dir.to_string_lossy());
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        })
        .to_string();
        let port = self.handle.addr().port();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .expect("read timeout");
        write!(
            stream,
            "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.handle.discovery().token,
            body.len()
        )
        .expect("write request");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("read MCP response");
        let (_, response_body) = raw.split_once("\r\n\r\n").expect("HTTP response");
        let response: Value = serde_json::from_str(response_body)
            .unwrap_or_else(|err| panic!("`{tool}` returned no JSON ({err}): {raw}"));
        if response["result"]["isError"] == false {
            Ok(response["result"]["structuredContent"].clone())
        } else {
            Err(response)
        }
    }

    fn call_ok(&self, tool: &str, dir: &Path, arguments: Value) -> Value {
        self.call(tool, dir, arguments)
            .unwrap_or_else(|response| panic!("`{tool}` failed: {response}"))
    }

    fn import_font(&self, dir: &Path, fixture: &str) -> Value {
        self.call_ok(
            MCP_TOOL_IMPORT_MEDIA,
            dir,
            json!({ "source_path": font_fixture(fixture), "media_id": "media-font" }),
        )["media"]
            .clone()
    }

    /// Runs both tools on `target` and requires them to agree.
    fn frame(&self, dir: &Path, target: Value) -> Frame {
        let arguments = json!({ "deliverable_id": DELIVERABLE, "target": target });
        let inspected =
            self.call_ok(MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, dir, arguments.clone());
        let rendered = self.call_ok(MCP_TOOL_RENDER_FRAME, dir, arguments);
        assert_eq!(
            rendered["diagnostics"], inspected["diagnostics"],
            "render_frame and inspect_layout_diagnostics must agree"
        );
        let png = fs::read(rendered["output_path"].as_str().expect("output_path"))
            .expect("read rendered PNG");
        Frame {
            diagnostics: rendered["diagnostics"]
                .as_array()
                .expect("diagnostics array")
                .clone(),
            image: decode_png_bytes(&png).expect("decode rendered PNG"),
        }
    }

    fn page(&self, dir: &Path) -> Frame {
        self.frame(dir, json!({ "kind": "page", "page_index": 0 }))
    }

    async fn stop(self) {
        self.handle.shutdown().await.expect("shutdown daemon");
    }
}

impl Frame {
    fn of_kind(&self, kind: &str) -> Vec<Value> {
        self.diagnostics
            .iter()
            .filter(|diag| diag["kind"] == kind)
            .cloned()
            .collect()
    }

    /// `layer_id -> requested` for every `font_fallback`; all must resolve to Liberation Sans.
    fn fallbacks(&self) -> BTreeMap<String, String> {
        let found = self.of_kind("font_fallback");
        let by_layer: BTreeMap<String, String> = found
            .iter()
            .map(|diag| {
                assert_eq!(diag["resolved"], FALLBACK_FAMILY, "resolved family: {diag}");
                (
                    diag["layer_id"].as_str().expect("layer_id").to_string(),
                    diag["requested"].as_str().expect("requested").to_string(),
                )
            })
            .collect();
        assert_eq!(by_layer.len(), found.len(), "one font_fallback per layer: {found:?}");
        by_layer
    }

    /// Width and height of the bounding box around all bright pixels.
    fn ink_size(&self) -> (usize, usize) {
        let width = usize::try_from(self.image.width).expect("width");
        let lit: Vec<(usize, usize)> = self
            .image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[0] >= 128)
            .map(|(index, _)| (index % width, index / width))
            .collect();
        let extent = |values: Vec<usize>| match (values.iter().min(), values.iter().max()) {
            (Some(low), Some(high)) => high - low + 1,
            _ => 0,
        };
        (
            extent(lit.iter().map(|&(x, _)| x).collect()),
            extent(lit.iter().map(|&(_, y)| y).collect()),
        )
    }

    fn assert_ink(&self, expected: (usize, usize), what: &str) {
        let (width, height) = self.ink_size();
        assert!(
            width.abs_diff(expected.0) <= 4 && height.abs_diff(expected.1) <= 4,
            "{what}: expected ink of about {expected:?}px, got ({width}, {height})px"
        );
    }
}

fn expected_fallbacks(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|&(layer, family)| (layer.to_string(), family.to_string()))
        .collect()
}

fn asset_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![dir.join("assets")];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).into_iter().flatten() {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[tokio::test]
async fn unresolved_families_are_reported_by_both_tools_and_resolved_ones_are_not() {
    let tmp = TempDir::new().expect("tempdir");
    let mut hidden = text_layer("hidden", "Hidden", UNKNOWN_FAMILY, 100.0);
    hidden.visible = false;
    let layers = vec![
        text_layer("generic-sans", "Aa", "sans-serif", 100.0),
        text_layer("generic-serif", "Aa", "serif", 100.0),
        text_layer("generic-mono", "Aa", "monospace", 100.0),
        text_layer("named-sans", "Aa", "Liberation Sans", 100.0),
        text_layer("named-serif", "Aa", "Liberation Serif", 100.0),
        text_layer("named-mono", "Aa", "Liberation Mono", 100.0),
        // Family names match case-insensitively, so this resolves too.
        text_layer("lowercase-mono", "Aa", "liberation mono", 100.0),
        text_layer("unknown", "Aa", UNKNOWN_FAMILY, 100.0),
        text_layer("nerd-font", "Aa", "JetBrainsMono Nerd Font", 100.0),
        text_layer("bound", "Aa", "Liberation Sans", 100.0),
        hidden,
    ];
    let dir = seed_project(&tmp, "families", layers);
    // A `font.*` Variable is reported with its evaluated value, not the layer's own literal.
    let (_, mut project) = load_project_dir(&dir).expect("load project");
    let token = VariableId::new("font.heading").expect("variable id");
    project.variables.insert(
        token.clone(),
        Variable {
            id: token.clone(),
            name: None,
            value: VariableValue::Font("Zonda Missing Token".to_string()),
            ext: BTreeMap::new(),
        },
    );
    project.set_layer_binding(
        COMPOSITION.to_string(),
        PAGE.to_string(),
        "bound".to_string(),
        LayerProperty::TextFontFamily,
        Some(token),
    );
    save_project_dir(&dir, &project).expect("save bound project");

    let studio = Studio::start(&tmp).await;
    assert_eq!(
        studio.page(&dir).fallbacks(),
        expected_fallbacks(&[
            ("bound", "Zonda Missing Token"),
            ("nerd-font", "JetBrainsMono Nerd Font"),
            ("unknown", UNKNOWN_FAMILY),
        ])
    );
    studio.stop().await;
}

#[tokio::test]
async fn adversarial_many_fallbacks_stay_within_the_diagnostic_cap() {
    let tmp = TempDir::new().expect("tempdir");
    let layer_count = MAX_LAYOUT_DIAGNOSTICS + 6;
    // A 10-column grid of tiny labels: nothing overlaps, so `font_fallback` is the only finding.
    let layers = (0..layer_count)
        .map(|index| {
            let mut layer = text_layer(&format!("layer-{index}"), "a", UNKNOWN_FAMILY, 0.0);
            let (column, row) = (index % 10, index / 10);
            layer.transform.x = 50.0 + 60.0 * column as f32;
            layer.transform.y = 30.0 + 20.0 * row as f32;
            if let LayerKind::Text { style, .. } = &mut layer.content {
                style.font_size = 10.0;
            }
            layer
        })
        .collect();
    let dir = seed_project(&tmp, "capped", layers);
    let studio = Studio::start(&tmp).await;

    let frame = studio.page(&dir);
    assert_eq!(frame.diagnostics.len(), MAX_LAYOUT_DIAGNOSTICS);
    assert_eq!(frame.fallbacks().len(), MAX_LAYOUT_DIAGNOSTICS);
    let inspected = studio.call_ok(
        MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
        &dir,
        json!({ "deliverable_id": DELIVERABLE, "page_index": 0 }),
    );
    assert_eq!(inspected["truncated"], true);
    assert_eq!(
        inspected["total_count"], layer_count,
        "every fallback must be counted"
    );
    studio.stop().await;
}

fn seed_caption_project(tmp: &TempDir, name: &str, font_family: &str) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join(name), "Captions", "2026-12-21T10:00:00Z")
            .expect("init project");
    let second = Ticks::from_seconds(1).expect("1s");
    let transcript = save_transcript_asset(
        &dir,
        &TranscriptDocument {
            schema_version: 1,
            id: "tx-1".to_string(),
            source_media_id: None,
            language: "en".to_string(),
            words: vec![TranscriptWord {
                index: 0,
                text: "iiii".to_string(),
                start: Ticks::ZERO,
                end: second,
                confidence_bps: None,
            }],
        },
        None,
    )
    .expect("save transcript");
    project
        .transcripts
        .insert(transcript.id.clone(), transcript.clone());
    project.compositions.insert(
        COMPOSITION.to_string(),
        Composition {
            id: COMPOSITION.to_string(),
            name: "Captions".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 160,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: second,
                    tracks: vec![Track {
                        id: "track-captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![Clip {
                            id: "cap-0".to_string(),
                            name: "iiii".to_string(),
                            media_id: transcript.id,
                            timeline_in: Ticks::ZERO,
                            duration: second,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 80.0,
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
        DELIVERABLE.to_string(),
        deliverable(ExportFormat::Mp4, 320, 160),
    );
    let white = ColorRgba::from_u8(255, 255, 255, 255);
    let track_style = CaptionTrackStyle {
        track_style: Some(AppliedCaptionStyleRef {
            preset_id: None,
            plugin_id: None,
            style: CaptionStyle {
                mode: CaptionAnimationMode::WordHighlight,
                font_family: font_family.to_string(),
                font_size: Some(50.0),
                font_weight: 400,
                active_font_weight: 400,
                alignment: TextAlignment::Center,
                max_width: None,
                max_words_per_line: 3,
                max_gap_ticks: None,
                base_color: white,
                active_color: white,
                spoken_color: white,
                scale_curve: CaptionScaleCurve {
                    base_scale: 1.0,
                    peak_scale: 1.0,
                    settle_scale: 1.0,
                    peak_at: 0.5,
                    easing: CaptionEasing::EaseOutCubic,
                },
                background_pill: None,
                outline: None,
                shadow: None,
            },
        }),
        clip_styles: BTreeMap::new(),
    };
    let ext = AppliedCaptionStylesExt {
        tracks: BTreeMap::from([(
            COMPOSITION.to_string(),
            BTreeMap::from([("track-captions".to_string(), track_style)]),
        )]),
        ..AppliedCaptionStylesExt::default()
    };
    write_caption_styles_ext(&mut project, &ext).expect("write caption styles");
    save_project_dir(&dir, &project).expect("save project");
    dir
}

#[tokio::test]
async fn styled_captions_report_fallback_until_their_font_is_imported() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = seed_caption_project(&tmp, "captions", BLOCK_FAMILY);
    let studio = Studio::start(&tmp).await;
    let tick_zero = json!({ "kind": "tick", "ticks": 0 });

    let before = studio.frame(&dir, tick_zero.clone()).fallbacks();
    assert_eq!(before.values().collect::<Vec<_>>(), [BLOCK_FAMILY]);

    studio.import_font(&dir, BLOCK_TTF);
    let after = studio.frame(&dir, tick_zero);
    assert_eq!(after.fallbacks(), BTreeMap::new());
    after.assert_ink((200, 35), "caption in the Project font");
    studio.stop().await;
}

#[tokio::test]
async fn imported_font_resolves_by_name_and_undo_brings_the_fallback_back() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = seed_project(
        &tmp,
        "imported",
        vec![text_layer("title", "iiii", BLOCK_FAMILY, 100.0)],
    );
    let studio = Studio::start(&tmp).await;
    let fallback = expected_fallbacks(&[("title", BLOCK_FAMILY)]);

    let before = studio.page(&dir);
    assert_eq!(before.fallbacks(), fallback);

    let media = studio.import_font(&dir, BLOCK_TTF);
    assert!(
        media["asset_path"]
            .as_str()
            .is_some_and(|path| path.starts_with("assets/")),
        "a Project font must be stored inside the Project: {media}"
    );
    let imported = studio.page(&dir);
    assert_eq!(imported.fallbacks(), BTreeMap::new());
    imported.assert_ink((400, 70), "text in the imported font");

    // The advertised `AddSmartMedia` schema must accept the record the daemon just created.
    fn media_kind_enum(schema: &Value) -> Option<&Vec<Value>> {
        match schema {
            Value::Object(map) => map
                .get("enum")
                .and_then(Value::as_array)
                .filter(|kinds| kinds.contains(&json!("image")) && kinds.contains(&json!("audio")))
                .or_else(|| map.values().find_map(media_kind_enum)),
            Value::Array(items) => items.iter().find_map(media_kind_enum),
            _ => None,
        }
    }
    let schema = command_json_schema(Some("AddSmartMedia"));
    assert!(
        media_kind_enum(&schema)
            .expect("media kind enum in AddSmartMedia schema")
            .contains(&media["kind"]),
        "command schema must list media kind {}",
        media["kind"]
    );

    studio.call_ok(MCP_TOOL_UNDO, &dir, json!({}));
    let undone = studio.page(&dir);
    assert_eq!(undone.fallbacks(), fallback);
    assert!(
        undone.image.pixels == before.image.pixels,
        "undoing the import must render the fallback face again"
    );
    studio.stop().await;
}

#[tokio::test]
async fn layout_measurement_and_export_use_the_project_font() {
    let tmp = TempDir::new().expect("tempdir");
    // `iiii` is about 89px wide in Liberation Sans and 400px in the fixture font, so only the
    // Project font overflows a 200px box.
    let mut boxed = text_layer("boxed", "iiii", BLOCK_FAMILY, 100.0);
    let LayerKind::Text { style, .. } = &mut boxed.content else {
        unreachable!("text_layer builds a text layer");
    };
    style.max_width = Some(200.0);
    let dir = seed_project(&tmp, "measured", vec![boxed]);
    let studio = Studio::start(&tmp).await;

    assert_eq!(studio.page(&dir).of_kind("text_overflow"), Vec::<Value>::new());
    studio.import_font(&dir, BLOCK_TTF);
    let frame = studio.page(&dir);
    let overflow = frame.of_kind("text_overflow");
    assert_eq!(overflow.len(), 1, "diagnostics: {:?}", frame.diagnostics);
    assert_eq!(overflow[0]["layer_id"], "boxed");
    let overflow_x = overflow[0]["overflow_x_px"].as_f64().expect("overflow_x_px");
    assert!(
        (overflow_x - 200.0).abs() <= 2.0,
        "overflow must be measured in the Project font: {overflow_x}"
    );

    let started = studio.call_ok(
        MCP_TOOL_EXPORT_START,
        &dir,
        json!({ "deliverable_id": DELIVERABLE, "format": "png", "output_name": "fonts.png" }),
    );
    let job_id = started["job"]["job_id"]
        .as_str()
        .or_else(|| started["job_id"].as_str())
        .unwrap_or_else(|| panic!("export_start returned no job_id: {started}"))
        .to_string();
    let exported = dir.join("exports").join("fonts.png");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let status = studio
            .call_ok(MCP_TOOL_EXPORT_STATUS, &dir, json!({ "job_id": job_id }))
            .to_string();
        assert!(!status.contains("\"failed\""), "export failed: {status}");
        if status.contains("\"completed\"") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "export did not finish: {status}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let exported = decode_png_bytes(&fs::read(exported).expect("read export")).expect("decode");
    assert!(
        exported.pixels == frame.image.pixels,
        "an Export Job must render the same Project font as render_frame"
    );
    studio.stop().await;
}

#[tokio::test]
async fn adversarial_projects_never_share_fonts_even_under_one_family_name() {
    let tmp = TempDir::new().expect("tempdir");
    let layers = || vec![text_layer("title", "iiii", BLOCK_FAMILY, 100.0)];
    let tall = seed_project(&tmp, "tall", layers());
    let flat = seed_project(&tmp, "flat", layers());
    let bare = seed_project(&tmp, "bare", layers());
    let studio = Studio::start(&tmp).await;
    studio.import_font(&tall, BLOCK_TTF);
    studio.import_font(&flat, BLOCK_ALT_TTF);

    // Interleave the Projects so a font cached for one would leak into the next.
    for _ in 0..2 {
        let tall_frame = studio.page(&tall);
        assert_eq!(tall_frame.fallbacks(), BTreeMap::new());
        tall_frame.assert_ink((400, 70), "Project `tall`");

        assert_eq!(
            studio.page(&bare).fallbacks(),
            expected_fallbacks(&[("title", BLOCK_FAMILY)]),
            "a Project without the font must not see another Project's font"
        );

        let flat_frame = studio.page(&flat);
        assert_eq!(flat_frame.fallbacks(), BTreeMap::new());
        flat_frame.assert_ink((400, 10), "Project `flat`");
    }
    studio.stop().await;
}

#[tokio::test]
async fn adversarial_missing_or_altered_font_asset_falls_back_with_a_diagnostic() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = seed_project(
        &tmp,
        "tampered",
        vec![text_layer("title", "iiii", BLOCK_FAMILY, 100.0)],
    );
    let studio = Studio::start(&tmp).await;
    let fallback = expected_fallbacks(&[("title", BLOCK_FAMILY)]);
    let sans = studio.page(&dir);
    assert_eq!(sans.fallbacks(), fallback);

    let media = studio.import_font(&dir, BLOCK_TTF);
    let asset = dir.join(media["asset_path"].as_str().expect("asset_path"));
    let pristine = fs::read(&asset).expect("asset bytes");
    let other_font = fs::read(font_fixture(BLOCK_ALT_TTF)).expect("other font");
    assert_eq!(
        other_font.len(),
        pristine.len(),
        "the swapped font has the same size, so only its sha256 gives it away"
    );
    let mut padded = pristine.clone();
    padded.push(0);

    for (label, tampered) in [
        ("missing", None),
        ("emptied", Some(Vec::new())),
        ("truncated", Some(pristine[..pristine.len() / 2].to_vec())),
        ("padded", Some(padded)),
        ("swapped for another font", Some(other_font)),
        ("replaced by text", Some(b"not a font".to_vec())),
    ] {
        // The intact font renders first, so a stale in-memory copy would be caught below.
        let intact = studio.page(&dir);
        assert_eq!(intact.fallbacks(), BTreeMap::new(), "before `{label}`");
        intact.assert_ink((400, 70), "intact font");

        fs::remove_file(&asset).expect("remove asset");
        if let Some(bytes) = tampered {
            fs::write(&asset, bytes).expect("write altered asset");
        }
        let broken = studio.page(&dir);
        assert_eq!(broken.fallbacks(), fallback, "asset {label}");
        assert!(
            broken.image.pixels == sans.image.pixels,
            "asset {label} must render the fallback face"
        );
        fs::write(&asset, &pristine).expect("restore asset");
    }

    // A swapped-in sparse giant must be refused from its size, before it is read or hashed.
    fs::OpenOptions::new()
        .write(true)
        .open(&asset)
        .and_then(|file| file.set_len(4 * 1024 * 1024 * 1024))
        .expect("extend sparse asset");
    let started = std::time::Instant::now();
    assert_eq!(studio.page(&dir).fallbacks(), fallback, "giant asset");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a giant asset must be refused before reading it ({:?})",
        started.elapsed()
    );
    fs::write(&asset, &pristine).expect("restore asset");

    #[cfg(unix)]
    {
        // Same bytes behind a symlink: either tool may refuse, but it must not be used silently.
        fs::remove_file(&asset).expect("remove asset");
        std::os::unix::fs::symlink(font_fixture(BLOCK_TTF), &asset).expect("symlink asset");
        for tool in [MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, MCP_TOOL_RENDER_FRAME] {
            let arguments = json!({ "deliverable_id": DELIVERABLE, "page_index": 0 });
            if let Ok(result) = studio.call(tool, &dir, arguments) {
                assert!(
                    result["diagnostics"].to_string().contains("font_fallback"),
                    "`{tool}` silently used a symlinked font: {result}"
                );
            }
        }
    }
    studio.stop().await;
}

#[tokio::test]
async fn adversarial_forged_font_record_over_garbage_bytes_falls_back() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = seed_project(
        &tmp,
        "forged",
        vec![text_layer("title", "iiii", BLOCK_FAMILY, 100.0)],
    );
    let studio = Studio::start(&tmp).await;
    studio.import_font(&dir, BLOCK_TTF);
    let valid = fs::read(font_fixture(BLOCK_TTF)).expect("font bytes");
    let mut wild_offsets = valid.clone();
    for table in 0..usize::from(u16::from_be_bytes([valid[4], valid[5]])) {
        let record = 12 + table * 16;
        wild_offsets[record + 8..record + 12].copy_from_slice(&0xFFFF_FFF0_u32.to_be_bytes());
    }

    // The record's size and sha256 match the file, so only parsing can reject it.
    for (label, bytes) in [
        ("text", b"not a font at all".to_vec()),
        ("magic only", valid[..4].to_vec()),
        ("half a font", valid[..valid.len() / 2].to_vec()),
        ("out-of-range tables", wild_offsets),
    ] {
        let (canonical, mut project) = load_project_dir(&dir).expect("load project");
        let record = project.media.get_mut("media-font").expect("font record");
        let asset = canonical.join(&record.asset_path);
        fs::write(&asset, &bytes).expect("write forged font");
        record.sha256 = sha256_file(&asset).expect("forged sha");
        record.size_bytes = u64::try_from(bytes.len()).expect("size");
        save_project_dir(&canonical, &project).expect("save forged project");

        assert_eq!(
            studio.page(&dir).fallbacks(),
            expected_fallbacks(&[("title", BLOCK_FAMILY)]),
            "forged record over {label}"
        );
    }
    studio.stop().await;
}

#[tokio::test]
async fn adversarial_untrusted_font_sources_are_rejected_without_mutating_the_project() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = seed_project(&tmp, "untrusted", Vec::new());
    let studio = Studio::start(&tmp).await;
    // Anchor: a valid font imports, so the rejections below are meaningful.
    studio.import_font(&dir, BLOCK_TTF);

    let sources = tmp.path().join("sources");
    fs::create_dir_all(&sources).expect("mkdir sources");
    let valid = fs::read(font_fixture(BLOCK_TTF)).expect("font bytes");
    fs::write(sources.join("empty.ttf"), b"").expect("write");
    fs::write(sources.join("text.otf"), b"not a font").expect("write");
    fs::write(sources.join("truncated.ttf"), &valid[..valid.len() / 2]).expect("write");
    fs::copy(
        fixtures_dir().join("a2_sample_quad.png"),
        sources.join("image.ttf"),
    )
    .expect("copy png");
    fs::copy(font_fixture(BLOCK_TTF), sources.join("huge.ttf")).expect("copy font");
    fs::OpenOptions::new()
        .write(true)
        .open(sources.join("huge.ttf"))
        .and_then(|file| file.set_len(512 * 1024 * 1024))
        .expect("extend sparse font");
    fs::create_dir(sources.join("directory.ttf")).expect("mkdir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(font_fixture(BLOCK_TTF), sources.join("link.ttf"))
        .expect("symlink font");

    let json_before = fs::read(dir.join("zonda.json")).expect("zonda.json");
    let assets_before = asset_files(&dir);
    let traversal = sources.join("..").join("sources").join("text.otf");
    for source in [
        sources.join("empty.ttf"),
        sources.join("text.otf"),
        sources.join("truncated.ttf"),
        sources.join("image.ttf"),
        sources.join("huge.ttf"),
        sources.join("directory.ttf"),
        sources.join("link.ttf"),
        sources.join("missing.ttf"),
        traversal,
        PathBuf::from("relative.ttf"),
    ] {
        let result = studio.call(
            MCP_TOOL_IMPORT_MEDIA,
            &dir,
            json!({ "source_path": source, "media_id": "media-bad" }),
        );
        assert!(result.is_err(), "{} must be rejected: {result:?}", source.display());
        assert_eq!(
            fs::read(dir.join("zonda.json")).expect("zonda.json"),
            json_before,
            "{} must not change the Project",
            source.display()
        );
        assert_eq!(asset_files(&dir), assets_before, "{}", source.display());
    }
    studio.stop().await;
}

#[tokio::test]
async fn builtin_brand_kit_typography_tokens_resolve_without_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let studio = Studio::start(&tmp).await;
    let kits = builtin_brand_kit_manifests();
    assert!(!kits.is_empty(), "Zonda ships built-in Brand Kits");

    for (index, kit) in kits.iter().enumerate() {
        assert!(!kit.typography.is_empty(), "`{}` declares typography", kit.id);
        // The canary proves the diagnostic is live, so "no fallback" below means something.
        let mut layers = vec![text_layer("canary", "Aa", UNKNOWN_FAMILY, 100.0)];
        layers.extend(
            kit.typography
                .keys()
                .map(|key| text_layer(&format!("token-{key}"), "Aa", UNKNOWN_FAMILY, 100.0)),
        );
        let dir = seed_project(&tmp, &format!("kit-{index}"), layers);
        let client = studio.client();
        client
            .apply_brand_kit(&dir, &kit.id, Some(&studio.config_dir))
            .await
            .unwrap_or_else(|err| panic!("apply `{}`: {err}", kit.id));
        let bind = kit
            .typography
            .keys()
            .map(|key| Command::BindLayerVariable {
                composition_id: COMPOSITION.to_string(),
                page_id: PAGE.to_string(),
                layer_id: format!("token-{key}"),
                property: LayerProperty::TextFontFamily,
                variable_id: Some(brand_kit_font_variable_id(key).expect("font variable id")),
            })
            .collect();
        client
            .dispatch_tx(&dir, Transaction::new("Bind tokens", bind).expect("bind tx"))
            .await
            .expect("bind typography tokens");

        assert_eq!(
            studio.page(&dir).fallbacks(),
            expected_fallbacks(&[("canary", UNKNOWN_FAMILY)]),
            "every typography token of `{}` must resolve: {:?}",
            kit.id,
            kit.typography
        );
    }
    studio.stop().await;
}
