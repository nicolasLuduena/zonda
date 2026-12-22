use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use image::GenericImageView;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, AppliedShaderEffectsExt, AudioClip,
    AudioTrack, CAPTION_STYLE_EXT_NAMESPACE, CAPTION_STYLE_EXT_SCHEMA_VERSION,
    CaptionAnimationMode, CaptionEasing, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionScaleCurve, CaptionShadowStyle, CaptionStyle, CaptionTrackStyle, Clip, ColorRgba,
    Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME, Deliverable, ExportFormat, Layer,
    LayerKind, LayerProperty, PROJECT_FILE_NAME, Page, SHADER_EFFECTS_EXT_NAMESPACE,
    SHADER_EFFECTS_EXT_SCHEMA_VERSION, ShaderAsset, ShaderFilterBinding, ShaderKind,
    ShaderParamSpec, ShaderParamValue, ShaderSource, TextAlignment, TextStyle, Timeline, Track,
    TrackKind, Transform2D, VariableId, eval_static_composition_pages, load_project_dir,
    sha256_bytes, sha256_file,
};
use zonda_proto::{Command as ProtoCommand, Transaction};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, compare_rgba_images, decode_png_bytes,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths, WsEvent};
use zonda_ui::playback::ViewRebuildCounter;
use zonda_ui::viewport::fit_canvas_rect_in_slot;

const REEL_EXPORT_WIDTH: u32 = 360;
const REEL_EXPORT_HEIGHT: u32 = 640;
const CAROUSEL_EXPORT_WIDTH: u32 = 384;
const CAROUSEL_EXPORT_HEIGHT: u32 = 480;
const QA_REEL_TICKS_MS: i64 = 300;
const BRAND_KIT_STUDIO_ID: &str = "zonda.brand.studio-ember";

const INLINE_COLOR_GRADE_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}
@group(0) @binding(0) var<uniform> params: EffectUniforms;
@group(1) @binding(0) var input_tex: texture_2d<f32>;
@group(1) @binding(1) var input_sampler: sampler;
@fragment fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let px = textureSample(input_tex, input_sampler, uv);
    let contrast = clamp(params.p1.y, 0.0, 4.0);
    let rgb = clamp((px.rgb - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
    let a = clamp(px.a * params.control.y, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
    let current = std::env::current_exe().expect("current_exe");
    let target_profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target profile dir");
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

fn ensure_mock_acp_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_bin("zonda-acp", "zonda-mock-acp"))
        .clone()
}

fn ensure_mock_whisper_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_bin("zonda-plugin", "zonda-mock-whisper"))
        .clone()
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

/// A capture's `--settle` wait counts as frame time, so a run that checks the frame budget goes
/// without it.
fn settle_flag() -> Option<&'static str> {
    (!should_enforce_120hz_frame_budget()).then_some("--settle")
}

fn parse_over_budget_frames(stderr: &str) -> Option<(usize, usize)> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("over budget ").nth(1) {
            let mut parts = rest.split_whitespace();
            let over: usize = parts.next()?.parse().ok()?;
            let _of = parts.next()?;
            let total: usize = parts.next()?.parse().ok()?;
            return Some((over, total));
        }
    }
    None
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4);
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
}

fn element_text(tree: &Value, key: &str) -> String {
    find_element(tree, key)
        .and_then(|e| e.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected text on element `{key}` in tree JSON"))
        .to_string()
}

fn tree_view_rebuilds(tree: &Value) -> u64 {
    let desc = find_element(tree, "zonda-shell-root")
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .expect("expected description with view_rebuilds counter on zonda-shell-root");
    ViewRebuildCounter::parse_tree_marker(desc)
        .unwrap_or_else(|| panic!("invalid view_rebuilds description `{desc}`"))
}

fn pane_order(tree: &Value) -> Vec<&'static str> {
    let mut pairs = Vec::new();
    for key in ["pane-slot-resources", "pane-slot-canvas", "pane-slot-chat"] {
        let rect = element_rect(tree, key);
        pairs.push((rect[0], key));
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    pairs.into_iter().map(|(_, k)| k).collect()
}

fn read_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read tree {}: {e}", path.display())),
    )
    .expect("parse tree json");
    assert_eq!(
        v["warnings"],
        Value::Array(vec![]),
        "tree {} must have zero warnings, got: {}",
        path.display(),
        v["warnings"]
    );
    v
}

fn collect_tree_strings(node: &Value, texts: &mut Vec<String>) {
    match node {
        Value::String(s) => texts.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_tree_strings(item, texts);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(k.as_str(), "text" | "label" | "help" | "value" | "name")
                    && let Some(s) = v.as_str()
                {
                    texts.push(s.to_string());
                } else {
                    collect_tree_strings(v, texts);
                }
            }
        }
        _ => {}
    }
}

fn compute_psnr_and_max_delta(a: &image::DynamicImage, b: &image::DynamicImage) -> (f64, u8) {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "snapshot dimensions must match golden"
    );
    let a_rgba = a.to_rgba8();
    let b_rgba = b.to_rgba8();
    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let total_channels = (a_rgba.width() as f64) * (a_rgba.height() as f64) * 4.0;
    for (pa, pb) in a_rgba.pixels().zip(b_rgba.pixels()) {
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            if d > max_delta {
                max_delta = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
    }
    if sum_sq == 0.0 {
        return (f64::INFINITY, 0);
    }
    let mse = sum_sq / total_channels;
    let psnr = 10.0 * ((255.0_f64 * 255.0_f64) / mse).log10();
    (psnr, max_delta)
}

fn crop_live_viewport_from_snapshot(
    snap: &image::DynamicImage,
    tree: &Value,
    scale: f32,
    canvas_w: u32,
    canvas_h: u32,
) -> (RgbaImageBuffer, u32, u32) {
    let logical_rect = element_rect(tree, "canvas-gpu-viewport");
    let s = f64::from(scale);
    let dev_x0 = (logical_rect[0] * s).round() as f32;
    let dev_y0 = (logical_rect[1] * s).round() as f32;
    let dev_x1 = ((logical_rect[0] + logical_rect[2]) * s).round() as f32;
    let dev_y1 = ((logical_rect[1] + logical_rect[3]) * s).round() as f32;
    let dev_slot_rect = [
        dev_x0,
        dev_y0,
        (dev_x1 - dev_x0).max(0.0),
        (dev_y1 - dev_y0).max(0.0),
    ];
    let fitted = fit_canvas_rect_in_slot(dev_slot_rect, canvas_w, canvas_h)
        .expect("fit canvas rect in viewport slot");
    let fx = fitted[0].max(0.0) as u32;
    let fy = fitted[1].max(0.0) as u32;
    let fw = fitted[2] as u32;
    let fh = fitted[3] as u32;
    assert!(
        fw >= 64 && fh >= 48,
        "fitted viewport rect too small: {fitted:?}"
    );
    let rgba = snap.to_rgba8();
    let mut pixels = Vec::with_capacity((fw * fh * 4) as usize);
    for y in fy..(fy + fh) {
        for x in fx..(fx + fw) {
            let px = rgba.get_pixel(x, y);
            pixels.extend_from_slice(&px.0);
        }
    }
    let cropped = RgbaImageBuffer::new(fw, fh, pixels).expect("cropped viewport buffer");
    (cropped, fw, fh)
}

fn verify_or_update_ui_golden(golden_name: &str, actual_path: &Path, actual_img: &image::DynamicImage) {
    let golden_path = repo_root()
        .join("tests")
        .join("snapshots")
        .join(golden_name);
    if should_update_goldens() {
        fs::copy(actual_path, &golden_path).expect("write updated UI golden");
    }
    assert!(
        golden_path.is_file(),
        "missing UI snapshot golden at {}",
        golden_path.display()
    );
    let golden_img = image::open(&golden_path).expect("open UI golden png");
    let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
    assert!(
        max_delta <= 2 || psnr >= 45.0,
        "UI snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
    );
}

fn post_daemon_json(port: u16, token: &str, path: &str, payload: &Value) -> Value {
    let body = serde_json::to_string(payload).expect("serialize daemon request");
    let raw = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback zondad");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set read timeout");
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
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    assert!(
        (200..300).contains(&status),
        "POST {path} returned HTTP {status}:\n{resp_body}"
    );
    serde_json::from_str(resp_body)
        .unwrap_or_else(|e| panic!("invalid JSON from POST {path}: {e}\n{resp_body}"))
}

struct SourceFingerprint {
    path: PathBuf,
    sha256: String,
    mtime: SystemTime,
}

impl SourceFingerprint {
    fn capture(path: &Path) -> Self {
        let sha256 = sha256_file(path).expect("sha256");
        let meta = fs::metadata(path).expect("meta");
        let mtime = meta.modified().expect("mtime");
        Self {
            path: path.to_path_buf(),
            sha256,
            mtime,
        }
    }

    fn assert_unchanged(&self, stage: &str) {
        assert_eq!(
            sha256_file(&self.path).expect("re-sha256"),
            self.sha256,
            "source SHA-256 mutated after {stage}"
        );
        let meta = fs::symlink_metadata(&self.path).expect("symlink_metadata");
        assert!(!meta.file_type().is_symlink());
        assert_eq!(
            meta.modified().expect("re-mtime"),
            self.mtime,
            "source mtime mutated after {stage}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(meta.nlink(), 1, "source nlink != 1 after {stage}");
        }
    }
}

fn assert_no_symlinks_or_hardlinks(root: &Path, stage: &str) {
    fn visit(dir: &Path, stage: &str) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            let meta = fs::symlink_metadata(&path).expect("symlink_metadata");
            assert!(
                !meta.file_type().is_symlink(),
                "forbidden symlink at `{}` ({stage})",
                path.display()
            );
            if meta.is_dir() {
                visit(&path, stage);
            } else if meta.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(
                        meta.nlink(),
                        1,
                        "forbidden hardlink at `{}` ({stage})",
                        path.display()
                    );
                }
            }
        }
    }
    visit(root, stage);
}

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt for cleanup");
        rt.block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.runtime_dir).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

fn build_campaign_pack_ui_agent_tx(
    locale: &str,
    slide1_title: &str,
    slide2_title: &str,
    reel_copy: &str,
    carousel_copy: &str,
) -> Transaction {
    // 1. Validated inline WGSL color-grade filter on `comp-reel` video clip.
    let mut shader_ext = AppliedShaderEffectsExt {
        schema_version: SHADER_EFFECTS_EXT_SCHEMA_VERSION,
        shaders: BTreeMap::new(),
        layer_filters: BTreeMap::new(),
        clip_filters: BTreeMap::new(),
        transitions: BTreeMap::new(),
    };
    shader_ext.shaders.insert(
        "color-grade".to_string(),
        ShaderAsset {
            id: "color-grade".to_string(),
            name: "Campaign Color Grade".to_string(),
            kind: ShaderKind::Filter,
            source: ShaderSource::Inline {
                wgsl: INLINE_COLOR_GRADE_WGSL.to_string(),
            },
            sha256: Some(sha256_bytes(INLINE_COLOR_GRADE_WGSL.as_bytes())),
            params: vec![ShaderParamSpec {
                name: "contrast".to_string(),
                slot: 1,
                component: 1,
                default: ShaderParamValue::Float(1.0),
                min: Some(0.0),
                max: Some(4.0),
            }],
        },
    );
    let mut filter_params = BTreeMap::new();
    filter_params.insert("contrast".to_string(), ShaderParamValue::Float(1.18));
    shader_ext
        .clip_filters
        .entry("comp-reel".to_string())
        .or_default()
        .entry("track-video".to_string())
        .or_default()
        .insert(
            "clip-video-main".to_string(),
            vec![ShaderFilterBinding {
                id: "filter-reel-grade".to_string(),
                shader_id: "color-grade".to_string(),
                enabled: true,
                params: filter_params,
            }],
        );

    // 2. Animated word-highlight caption style on `comp-reel/track-captions`.
    let mut caption_ext = AppliedCaptionStylesExt {
        schema_version: CAPTION_STYLE_EXT_SCHEMA_VERSION,
        tracks: BTreeMap::new(),
    };
    caption_ext
        .tracks
        .entry("comp-reel".to_string())
        .or_default()
        .insert(
            "track-captions".to_string(),
            CaptionTrackStyle {
                track_style: Some(AppliedCaptionStyleRef {
                    preset_id: Some("word-highlight".to_string()),
                    plugin_id: Some("zonda.builtin.caption-styles".to_string()),
                    style: CaptionStyle {
                        mode: CaptionAnimationMode::WordHighlight,
                        font_family: "Liberation Sans".to_string(),
                        font_size: Some(54.0),
                        font_weight: 700,
                        active_font_weight: 800,
                        alignment: TextAlignment::Center,
                        max_words_per_line: 3,
                        max_width: Some(860.0),
                        max_gap_ticks: None,
                        base_color: ColorRgba::from_u8(248, 250, 252, 255),
                        active_color: ColorRgba::from_u8(244, 162, 97, 255),
                        spoken_color: ColorRgba::from_u8(226, 232, 240, 255),
                        scale_curve: CaptionScaleCurve {
                            base_scale: 1.0,
                            peak_scale: 1.12,
                            settle_scale: 1.05,
                            peak_at: 0.25,
                            easing: CaptionEasing::EaseOutCubic,
                        },
                        background_pill: Some(CaptionPillStyle {
                            scope: CaptionPillScope::ActiveWord,
                            color: ColorRgba::from_u8(230, 45, 58, 224),
                            padding_x: 14.0,
                            padding_y: 8.0,
                            corner_radius: 12.0,
                        }),
                        outline: Some(CaptionOutlineStyle {
                            color: ColorRgba::from_u8(15, 20, 25, 255),
                            width_px: 3.0,
                        }),
                        shadow: Some(CaptionShadowStyle {
                            color: ColorRgba::from_u8(0, 0, 0, 180),
                            offset_x: 0.0,
                            offset_y: 4.0,
                            blur_px: 4.0,
                        }),
                    },
                }),
                clip_styles: BTreeMap::new(),
            },
        );

    let carousel_comp = Composition {
        id: "comp-carousel".to_string(),
        name: "Campaign Carousel 4:5".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "slide-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1350,
                    background: ColorRgba::from_u8(15, 20, 25, 255),
                    layers: vec![
                        Layer {
                            id: "layer-hero-quad".to_string(),
                            name: "Hero Graphic".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 540.0,
                                y: 460.0,
                                scale_x: 16.0,
                                scale_y: 16.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-hero-quad".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-slide1-headline".to_string(),
                            name: "Slide 1 Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 540.0,
                                y: 980.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: slide1_title.to_string(),
                                language: locale.to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 88.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(860.0),
                                },
                            },
                        },
                    ],
                },
                Page {
                    id: "slide-2".to_string(),
                    name: "Slide 2".to_string(),
                    width: 1080,
                    height: 1350,
                    background: ColorRgba::from_u8(26, 34, 44, 255),
                    layers: vec![Layer {
                        id: "layer-slide2-headline".to_string(),
                        name: "Slide 2 Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 540.0,
                            y: 680.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: slide2_title.to_string(),
                            language: locale.to_string(),
                            style: TextStyle {
                                font_family: "Liberation Sans".to_string(),
                                font_size: 72.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(860.0),
                            },
                        },
                    }],
                },
            ],
        },
    };

    let preset_4_5_ext = json!({
        "preset_id": "4:5",
        "plugin_id": "zonda.builtin.platform-presets",
        "name": "Feed Portrait (4:5)",
        "aspect_ratio": "4:5",
        "width": 1080,
        "height": 1350,
        "platforms": ["Instagram Feed", "LinkedIn"],
        "export_defaults": {
            "format": "png",
            "frame_rate": { "num": 30, "den": 1 }
        },
        "safe_zones": {
            "action_safe": { "x": 0.05, "y": 0.05, "width": 0.90, "height": 0.90 },
            "title_safe": { "x": 0.10, "y": 0.10, "width": 0.80, "height": 0.80 }
        }
    });

    Transaction::new(
        format!("ACP Campaign Pack build ({locale})"),
        vec![
            ProtoCommand::SetProjectExt {
                namespace: SHADER_EFFECTS_EXT_NAMESPACE.to_string(),
                value: Some(serde_json::to_value(&shader_ext).expect("shader ext json")),
            },
            ProtoCommand::SetProjectExt {
                namespace: CAPTION_STYLE_EXT_NAMESPACE.to_string(),
                value: Some(serde_json::to_value(&caption_ext).expect("caption ext json")),
            },
            ProtoCommand::CreateComposition {
                composition: carousel_comp,
            },
            ProtoCommand::CreateDeliverable {
                deliverable: Deliverable {
                    id: "deliv-carousel".to_string(),
                    name: "Campaign Carousel".to_string(),
                    composition_id: "comp-carousel".to_string(),
                    format: ExportFormat::Png,
                    width: CAROUSEL_EXPORT_WIDTH,
                    height: CAROUSEL_EXPORT_HEIGHT,
                    copy_docs: Vec::new(),
                },
            },
            ProtoCommand::SetProjectExt {
                namespace: "zonda.platform_preset.comp-carousel".to_string(),
                value: Some(preset_4_5_ext),
            },
            ProtoCommand::BindLayerVariable {
                composition_id: "comp-carousel".to_string(),
                page_id: "slide-1".to_string(),
                layer_id: "layer-slide1-headline".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(VariableId::new("color.primary").expect("var id")),
            },
            ProtoCommand::BindLayerVariable {
                composition_id: "comp-carousel".to_string(),
                page_id: "slide-2".to_string(),
                layer_id: "layer-slide2-headline".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(VariableId::new("color.accent").expect("var id")),
            },
            ProtoCommand::CreateCopyDoc {
                deliverable_id: "deliv-reel".to_string(),
                copy_doc: CopyDoc {
                    id: "copy-reel".to_string(),
                    title: "Reel Caption".to_string(),
                    path: "docs/reel-caption.md".to_string(),
                    language: Some(locale.to_string()),
                },
                content: reel_copy.to_string(),
            },
            ProtoCommand::CreateCopyDoc {
                deliverable_id: "deliv-carousel".to_string(),
                copy_doc: CopyDoc {
                    id: "copy-carousel".to_string(),
                    title: "Carousel Copy".to_string(),
                    path: "docs/carousel-copy.md".to_string(),
                    language: Some(locale.to_string()),
                },
                content: carousel_copy.to_string(),
            },
        ],
    )
    .expect("construct Campaign Pack UI agent tx")
}

struct SeededCampaignProject {
    project_dir: PathBuf,
    pre_turn_zonda_json: Vec<u8>,
    post_turn_zonda_json: Vec<u8>,
    reel_copy: String,
    carousel_copy: String,
    video_fp: SourceFingerprint,
    image_fp: SourceFingerprint,
}

#[allow(clippy::too_many_arguments)]
fn seed_campaign_pack_via_daemon(
    runtime_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
    scratch_root: &Path,
    zondad_bin: &Path,
    mock_acp_bin: &Path,
    mock_whisper_bin: &Path,
    locale: &str,
) -> SeededCampaignProject {
    let (project_name, slide1_title, slide2_title, reel_copy, carousel_copy) = if locale == "es" {
        (
            "Campaña Estudio ES",
            "¡ACCIÓN RÁPIDA!",
            "¿MÚSICA Y DISEÑO? ¡SÍ!",
            "# Descripción del Reel\n\n¡Hola niño! Acción rápida en días de música: ¿qué creamos hoy con Zonda?\n",
            "# Texto del Carrusel\n\n- Diapositiva 1: Acción rápida con Brand Kit\n- Diapositiva 2: ¿Música y diseño? ¡Sí, áéíóúñ¿¡!\n",
        )
    } else {
        (
            "Campaign Pack EN",
            "ZONDA STUDIO",
            "LOCAL CREATIVE FLOW",
            "# Launch Reel Caption\n\nShip 9:16 captioned reels locally with deterministic Brand Kit framing.\n",
            "# Launch Carousel Copy\n\n- Slide 1: Studio Ember visual identity\n- Slide 2: Fast local export parity\n",
        )
    };

    let src_dir = scratch_root.join(format!("ui-sources-{locale}"));
    fs::create_dir_all(&src_dir).expect("mkdir ui sources");
    let src_video = src_dir.join("campaign_source_av.mp4");
    let src_image = src_dir.join("campaign_hero_quad.png");
    fs::copy(fixture_av_mp4(), &src_video).expect("copy av mp4");
    fs::copy(fixture_quad_png(), &src_image).expect("copy quad png");
    let video_fp = SourceFingerprint::capture(&src_video);
    let image_fp = SourceFingerprint::capture(&src_image);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    let (project_dir, pre_turn_zonda_json, post_turn_zonda_json) = rt.block_on(async {
        let paths = DaemonPaths {
            runtime_dir: runtime_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            projects_dir: projects_dir.to_path_buf(),
            daemon_bin_override: Some(zondad_bin.to_path_buf()),
        };
        let conn = DaemonConnection::connect_or_spawn(&paths)
            .await
            .expect("connect_or_spawn zondad");
        let port = conn.discovery().port;
        let token = conn.discovery().token.clone();

        let created = conn
            .new_project(project_name, None, Some(config_dir), Some(projects_dir))
            .await
            .expect("create project");
        let proj_dir = fs::canonicalize(PathBuf::from(&created.project_dir))
            .expect("canonical project dir");
        let proj_str = proj_dir.to_string_lossy().into_owned();

        // Configure explicit BCP-47 locale in Project.ext.
        let locale_tx = Transaction::single(
            format!("Set locale {locale}"),
            ProtoCommand::SetProjectExt {
                namespace: "zonda.locale".to_string(),
                value: Some(json!(locale)),
            },
        )
        .expect("locale tx");
        conn.dispatch_tx(&proj_dir, &locale_tx)
            .await
            .expect("commit locale tx");

        // Write deterministic project-local mock Whisper manifest & reload plugins.
        let whisper_dir = proj_dir.join("plugins").join("whisper-mock");
        fs::create_dir_all(&whisper_dir).expect("mkdir whisper-mock");
        fs::write(
            whisper_dir.join("tool.json"),
            serde_json::to_string_pretty(&json!({
                "schema_version": 1,
                "id": "zonda.tool.whisper",
                "name": "Campaign Mock Whisper",
                "version": "0.1.0",
                "kind": "transcribe",
                "binary": mock_whisper_bin.to_string_lossy(),
                "args_template": ["--audio", "{audio_path}", "--language", "{language}"],
                "timeout_ms": 15000,
                "max_output_bytes": 1048576,
                "output_format": "whisper_json"
            }))
            .expect("serialize whisper manifest"),
        )
        .expect("write whisper manifest");
        let _ = conn
            .reload_plugins(Some(&proj_dir), Some(config_dir))
            .await
            .expect("reload plugins");

        // Apply starter Brand Kit (`zonda.brand.studio-ember`).
        let _ = conn
            .apply_brand_kit(&proj_dir, BRAND_KIT_STUDIO_ID, Some(config_dir))
            .await
            .expect("apply brand kit");

        // Smart Media Import for video + image.
        let imported_vid = conn
            .import_media(
                &proj_dir,
                &src_video,
                Some("media-reel-av"),
                Some("campaign_reel.mp4"),
                false,
            )
            .await
            .expect("import video");
        let _imported_img = conn
            .import_media(
                &proj_dir,
                &src_image,
                Some("media-hero-quad"),
                Some("campaign_hero.png"),
                false,
            )
            .await
            .expect("import image");

        let one_sec = Ticks::from_seconds(1).expect("1s");
        let reel_dur = imported_vid
            .media
            .duration
            .filter(|d| *d > Ticks::ZERO)
            .unwrap_or(one_sec);

        // Seed 9:16 timed Reel Composition + Deliverable + audio track.
        let seed_tx = Transaction::new(
            "Seed timed Reel",
            vec![
                ProtoCommand::CreateComposition {
                    composition: Composition {
                        id: "comp-reel".to_string(),
                        name: "Launch Reel 9:16".to_string(),
                        body: CompositionKind::Timed {
                            timeline: Timeline {
                                width: 1080,
                                height: 1920,
                                background: ColorRgba::from_u8(15, 20, 25, 255),
                                frame_rate: FrameRate::FPS_30,
                                duration: reel_dur,
                                tracks: vec![Track {
                                    id: "track-video".to_string(),
                                    name: "Main Video".to_string(),
                                    kind: TrackKind::Video,
                                    visible: true,
                                    clips: vec![Clip {
                                        id: "clip-video-main".to_string(),
                                        name: "Hero AV Clip".to_string(),
                                        media_id: "media-reel-av".to_string(),
                                        timeline_in: Ticks::ZERO,
                                        duration: reel_dur,
                                        source_in: Ticks::ZERO,
                                        playback_rate: Rational::ONE,
                                        opacity: 1.0,
                                        transform: Transform2D {
                                            x: 540.0,
                                            y: 780.0,
                                            scale_x: 12.0,
                                            scale_y: 12.0,
                                            rotation_deg: 0.0,
                                        },
                                    }],
                                }],
                            },
                        },
                    },
                },
                ProtoCommand::CreateDeliverable {
                    deliverable: Deliverable {
                        id: "deliv-reel".to_string(),
                        name: "Vertical Reel 9:16".to_string(),
                        composition_id: "comp-reel".to_string(),
                        format: ExportFormat::Mp4,
                        width: REEL_EXPORT_WIDTH,
                        height: REEL_EXPORT_HEIGHT,
                        copy_docs: Vec::new(),
                    },
                },
            ],
        )
        .expect("seed tx");
        conn.dispatch_tx(&proj_dir, &seed_tx)
            .await
            .expect("commit seed tx");

        let (_, mut proj_audio) = load_project_dir(&proj_dir).expect("load project");
        proj_audio.audio_tracks.insert(
            "comp-reel".to_string(),
            vec![AudioTrack {
                id: "track-audio-main".to_string(),
                name: "Voiceover Audio".to_string(),
                muted: false,
                gain: 1.0,
                clips: vec![AudioClip {
                    id: "clip-audio-main".to_string(),
                    name: "AV Audio".to_string(),
                    media_id: "media-reel-av".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: reel_dur,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            }],
        );
        let audio_tx = Transaction::single(
            "Attach audio track",
            ProtoCommand::RestoreDocument {
                document: Box::new(proj_audio),
                copy_docs: BTreeMap::new(),
            },
        )
        .expect("audio tx");
        conn.dispatch_tx(&proj_dir, &audio_tx)
            .await
            .expect("commit audio tx");

        let _ = conn
            .apply_platform_preset(&proj_dir, "comp-reel", "9:16", Some(config_dir))
            .await
            .expect("apply 9:16 preset");

        // Transcribe via external-process Whisper mock plugin.
        let _transcribe = post_daemon_json(
            port,
            &token,
            "/v1/plugins/tools/transcribe",
            &json!({
                "project_dir": proj_str,
                "composition_id": "comp-reel",
                "media_id": "media-reel-av",
                "language": locale,
                "tool_id": "zonda.tool.whisper",
                "transcript_id": format!("transcript-{locale}"),
                "track_id": "track-captions",
                "track_name": "Whisper Captions",
                "config_dir": config_dir.to_string_lossy()
            }),
        );

        let pre_turn_bytes =
            fs::read(proj_dir.join(PROJECT_FILE_NAME)).expect("read pre-turn zonda.json");

        // Run scripted ACP agent turn via zondad -> creates automatic pre-turn + post-turn snapshots!
        let agent_tx = build_campaign_pack_ui_agent_tx(
            locale,
            slide1_title,
            slide2_title,
            reel_copy,
            carousel_copy,
        );
        let qa_tick = Ticks::from_millis(QA_REEL_TICKS_MS)
            .expect("300ms")
            .as_i64();
        let script_path = scratch_root.join(format!("ui_acp_script_{locale}.json"));
        fs::write(
            &script_path,
            serde_json::to_string_pretty(&json!({
                "require_context": {
                    "locale": locale,
                    "brand_kit_id": BRAND_KIT_STUDIO_ID,
                    "required_skills": ["hook-writer", "repurposer", "visual-brand-qa"]
                },
                "steps": [
                    {
                        "id": "inspect-proj",
                        "title": "Inspect project",
                        "kind": "read",
                        "tool": "inspect_project",
                        "arguments": { "project_dir": "$CWD" }
                    },
                    {
                        "id": "author-pack",
                        "title": "Author Campaign Pack",
                        "kind": "edit",
                        "tool": "dispatch_transaction",
                        "arguments": {
                            "project_dir": "$CWD",
                            "transaction": agent_tx
                        }
                    },
                    {
                        "id": "qa-reel",
                        "title": "Visual QA Reel",
                        "kind": "read",
                        "tool": "render_frame",
                        "arguments": {
                            "project_dir": "$CWD",
                            "deliverable_id": "deliv-reel",
                            "target": { "kind": "tick", "ticks": qa_tick },
                            "show_safe_zones": false
                        }
                    }
                ]
            }))
            .expect("serialize ui acp script"),
        )
        .expect("write ui acp script");

        let mut ws = conn
            .connect_ws(Some(&proj_dir))
            .await
            .expect("connect ws");
        let _hello = ws.next_event().await.expect("ws open").expect("hello");

        let thread_id = format!("ui-campaign-{locale}");
        let _start_chat = post_daemon_json(
            port,
            &token,
            "/v1/chats/start",
            &json!({
                "project_dir": proj_str,
                "profile": "mock",
                "thread_id": thread_id,
                "title": format!("Campaign Pack Turn ({locale})"),
                "program": mock_acp_bin.to_string_lossy(),
                "args": ["--script", script_path.to_string_lossy()]
            }),
        );
        let prompt_ack = post_daemon_json(
            port,
            &token,
            "/v1/chats/prompt",
            &json!({
                "project_dir": proj_str,
                "thread_id": thread_id,
                "prompt": format!("[mcp-script] Build {locale} Campaign Pack for UI verification")
            }),
        );
        let turn_id = prompt_ack["turn_id"]
            .as_str()
            .expect("turn_id")
            .to_string();

        loop {
            let ev = tokio::time::timeout(Duration::from_secs(30), ws.next_event())
                .await
                .expect("WS timeout waiting for ACP turn")
                .expect("WS open")
                .expect("WS decode");
            if let WsEvent::AgentEvent {
                project_dir: ev_proj,
                thread_id: ev_thread,
                turn_id: ev_turn,
                event,
                ..
            } = ev
                && ev_proj == proj_str
                && ev_thread == thread_id
                && ev_turn == turn_id
            {
                match event.get("event").and_then(Value::as_str) {
                    Some("turn_completed") => break,
                    Some("turn_failed") => {
                        panic!("scripted ACP turn failed: {event}");
                    }
                    _ => {}
                }
            }
        }
        let _ = ws.close().await;

        let post_turn_bytes =
            fs::read(proj_dir.join(PROJECT_FILE_NAME)).expect("read post-turn zonda.json");
        assert_ne!(post_turn_bytes, pre_turn_bytes);

        (proj_dir, pre_turn_bytes, post_turn_bytes)
    });

    video_fp.assert_unchanged("UI Campaign Pack seed + ACP turn");
    image_fp.assert_unchanged("UI Campaign Pack seed + ACP turn");
    assert_no_symlinks_or_hardlinks(&project_dir, "UI Campaign Pack seed + ACP turn");

    SeededCampaignProject {
        project_dir,
        pre_turn_zonda_json,
        post_turn_zonda_json,
        reel_copy: reel_copy.to_string(),
        carousel_copy: carousel_copy.to_string(),
        video_fp,
        image_fp,
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_headless_ui_campaign_for_locale(
    ui_bin: &Path,
    zondad_bin: &Path,
    runtime_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
    scratch: &Path,
    seeded: &SeededCampaignProject,
    locale: &str,
) {
    let proj_str = seeded.project_dir.to_string_lossy().into_owned();

    // =========================================================================
    // Flow 1: Timed 9:16 Captioned Reel (120Hz playback, Chat-First <-> Editor-First,
    //         Ctrl+Shift+P Command Palette, constant view() rebuild counter, golden)
    // =========================================================================
    let reel_script_path = scratch.join(format!("i1_reel_flow_{locale}.json"));
    fs::write(
        &reel_script_path,
        r#"[
            {"t": 0.06, "type": "tap", "key": "mode-btn-editor-first", "hold": 0.02},
            {"t": 0.14, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.18, "type": "type", "text": "safe", "every": 0.01},
            {"t": 0.25, "type": "key", "name": "Enter"},
            {"t": 0.34, "type": "tap", "key": "btn-transport-play-pause", "hold": 0.02},
            {"t": 0.98, "type": "tap", "key": "btn-transport-play-pause", "hold": 0.02}
        ]"#,
    )
    .expect("write reel flow script");

    let reel_snap_path = scratch.join(format!("i1_ui_campaign_reel_{locale}.png"));
    let reel_tree_base = scratch.join(format!("i1_reel_tree_{locale}.json"));
    let reel_out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            reel_script_path.to_str().expect("reel script"),
            "--snap",
            reel_snap_path.to_str().expect("reel snap"),
            "--tree",
            reel_tree_base.to_str().expect("reel tree"),
            "--tree-at",
            "0.03,0.11,0.30,0.42,0.68,0.94",
            "--fps",
            "120",
            "--at",
            "1.06",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-reel",
            "--layout",
            "chat-first",
            "--locale",
            locale,
        ])
        .output()
        .expect("run zonda-ui reel flow");
    let reel_stderr = String::from_utf8_lossy(&reel_out.stderr);
    assert!(
        reel_out.status.success(),
        "zonda-ui reel flow ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&reel_out.stdout),
        reel_stderr
    );

    let t0_chat_first = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.0.json")));
    let t1_editor_first = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.1.json")));
    let t2_after_palette = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.2.json")));
    let t3_playing_early = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.3.json")));
    let t4_playing_mid = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.4.json")));
    let t5_playing_late = read_tree(&scratch.join(format!("i1_reel_tree_{locale}.5.json")));
    let t6_settled_paused = read_tree(&reel_tree_base);

    // 1a. Verify Chat-First -> Editor-First toggle.
    assert_eq!(
        pane_order(&t0_chat_first),
        vec!["pane-slot-resources", "pane-slot-chat", "pane-slot-canvas"],
        "initial Chat-First layout must place Chat as center primary pane ({locale})"
    );
    assert_eq!(
        pane_order(&t1_editor_first),
        vec!["pane-slot-resources", "pane-slot-canvas", "pane-slot-chat"],
        "tapping mode-btn-editor-first must switch to Editor-First ({locale})"
    );

    // 1b. Verify Ctrl+Shift+P Command Palette action toggled safe-zone overlay ON!
    assert!(
        find_element(&t2_after_palette, "viewport-safe-zone-indicator").is_some(),
        "Ctrl+Shift+P safe-zones command must activate viewport-safe-zone-indicator ({locale})"
    );

    // 1c. Verify constant playback view() rebuild counter across >= 60 consecutive 120Hz frames
    //     (0.42s -> 0.68s -> 0.94s = 62 frames at 120fps) while LiveText & Live<T> advance!
    let r_before_play = tree_view_rebuilds(&t2_after_palette);
    let r_play_1 = tree_view_rebuilds(&t3_playing_early);
    let r_play_2 = tree_view_rebuilds(&t4_playing_mid);
    let r_play_3 = tree_view_rebuilds(&t5_playing_late);
    let r_after_pause = tree_view_rebuilds(&t6_settled_paused);
    assert!(
        r_play_1 > r_before_play,
        "Play tap must increment view_rebuilds ({r_before_play} -> {r_play_1})"
    );
    assert_eq!(
        r_play_2, r_play_1,
        "view() must NOT rebuild during 120Hz Reel playback ({r_play_1} vs {r_play_2})"
    );
    assert_eq!(
        r_play_3, r_play_1,
        "view() must remain strictly constant across >= 60 playback frames ({r_play_1} vs {r_play_3})"
    );
    assert!(
        r_after_pause > r_play_3,
        "Pause tap must increment view_rebuilds ({r_play_3} -> {r_after_pause})"
    );
    assert_eq!(
        t6_settled_paused["animating"],
        Value::Bool(false),
        "paused Reel must settle with animating == false"
    );

    let tc1 = element_text(&t3_playing_early, "video-hud-timecode");
    let tc2 = element_text(&t4_playing_mid, "video-hud-timecode");
    let tc3 = element_text(&t5_playing_late, "video-hud-timecode");
    assert!(
        tc1 < tc2 && tc2 < tc3,
        "LiveText timecode must advance during 120Hz playback: {tc1} -> {tc2} -> {tc3}"
    );
    let fill1 = element_rect(&t3_playing_early, "video-playhead-fill")[2];
    let fill2 = element_rect(&t4_playing_mid, "video-playhead-fill")[2];
    let fill3 = element_rect(&t5_playing_late, "video-playhead-fill")[2];
    assert!(
        fill1 < fill2 && fill2 < fill3,
        "Live<T> playhead fill must grow during 120Hz playback: {fill1} -> {fill2} -> {fill3}"
    );

    // 1d. Verify Spanish localization in `es` tree.
    if locale == "es" {
        let mut es_texts = Vec::new();
        collect_tree_strings(&t6_settled_paused, &mut es_texts);
        for expected in ["PAUSADO", "Reproducir"] {
            assert!(
                es_texts.iter().any(|s| s.contains(expected)),
                "es Reel UI tree must localize `{expected}`"
            );
        }
    }

    let reel_img = image::open(&reel_snap_path).expect("open reel UI snap");
    verify_or_update_ui_golden(
        &format!("i1_ui_campaign_reel_{locale}_golden.png"),
        &reel_snap_path,
        &reel_img,
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&reel_stderr)
            .expect("expected Rune frame-budget summary in reel flow stderr");
        assert!(total >= 60);
        assert_eq!(
            over, 0,
            "Campaign Pack 120Hz Reel UI ({locale}) had frames > 8.33 ms:\n{reel_stderr}"
        );
    }

    // =========================================================================
    // Flow 2: Static 4:5 Multi-Page Carousel + Brand Kit + Cross-Format Live
    //         Viewport vs Offscreen PNG Export Parity + Safe-Zone Golden
    // =========================================================================
    let carousel_clean_snap = scratch.join(format!("i1_carousel_clean_{locale}.png"));
    let carousel_clean_tree_path = scratch.join(format!("i1_carousel_clean_{locale}.json"));
    let carousel_clean_out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .args([
            "--snap",
            carousel_clean_snap.to_str().expect("carousel clean snap"),
            "--tree",
            carousel_clean_tree_path.to_str().expect("carousel clean tree"),
            "--fps",
            "120",
            "--at",
            "0.22",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
            "--layout",
            "editor-first",
            "--locale",
            locale,
        ])
        .output()
        .expect("run zonda-ui carousel clean");
    let carousel_clean_stderr = String::from_utf8_lossy(&carousel_clean_out.stderr);
    assert!(
        carousel_clean_out.status.success(),
        "zonda-ui carousel clean ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&carousel_clean_out.stdout),
        carousel_clean_stderr
    );

    let carousel_clean_tree = read_tree(&carousel_clean_tree_path);
    assert!(find_element(&carousel_clean_tree, "slide-card-slide-1").is_some());
    assert!(find_element(&carousel_clean_tree, "slide-card-slide-2").is_some());

    // Cross-format render parity: live zonda-ui isolated Rgba16Float/srgb_blend viewport capture
    // vs offscreen Bgra8Unorm PNG export (`max per-channel delta <= 2/255` OR `PSNR >= 45 dB`).
    let carousel_clean_img = image::open(&carousel_clean_snap).expect("open carousel clean snap");
    let (live_crop, crop_w, crop_h) =
        crop_live_viewport_from_snapshot(&carousel_clean_img, &carousel_clean_tree, 2.0, 1080, 1350);

    let (_, project) = load_project_dir(&seeded.project_dir).expect("load project for parity");
    let eval_pages =
        eval_static_composition_pages(&project, "comp-carousel").expect("eval carousel pages");
    let mut page0_scene = eval_pages[0].clone();
    page0_scene.output_width = crop_w;
    page0_scene.output_height = crop_h;

    let offscreen_gpu = OffscreenGpu::new().expect("init offscreen gpu for live parity");
    let mut offscreen_renderer = SceneRenderer::new();
    let offscreen_png_path = seeded
        .project_dir
        .join("exports")
        .join(format!("ui_live_parity_{locale}.png"));
    let _ = offscreen_gpu
        .export_scene_png(
            &mut offscreen_renderer,
            &seeded.project_dir,
            &page0_scene,
            &offscreen_png_path,
        )
        .expect("export offscreen parity PNG");
    let offscreen_rgba =
        decode_png_bytes(&fs::read(&offscreen_png_path).expect("read offscreen parity PNG"))
            .expect("decode offscreen parity PNG");
    let live_parity = compare_rgba_images(&live_crop, &offscreen_rgba)
        .expect("compare live zonda-ui viewport vs offscreen PNG");
    assert!(
        live_parity.max_channel_delta <= 2 || live_parity.psnr_db >= 45.0,
        "live zonda-ui viewport vs offscreen PNG parity failed ({locale}): max_delta={}/255, psnr={:.2} dB ({crop_w}x{crop_h})",
        live_parity.max_channel_delta,
        live_parity.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&carousel_clean_stderr)
            .expect("expected Rune frame-budget summary in carousel clean stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Campaign Pack Carousel clean UI ({locale}) had frames > 8.33 ms:\n{carousel_clean_stderr}"
        );
    }

    // Capture Carousel UI golden WITH Platform Preset 4:5 safe-zone overlay toggled ON!
    let safe_script = scratch.join(format!("i1_carousel_safe_{locale}.json"));
    fs::write(
        &safe_script,
        r#"[{"t": 0.06, "type": "tap", "key": "btn-viewport-safe-zones", "hold": 0.02}]"#,
    )
    .expect("write carousel safe script");
    let carousel_safe_snap = scratch.join(format!("i1_ui_campaign_carousel_{locale}.png"));
    let carousel_safe_tree_path = scratch.join(format!("i1_ui_campaign_carousel_{locale}.json"));
    let carousel_safe_out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .args([
            "--script",
            safe_script.to_str().expect("safe script"),
            "--snap",
            carousel_safe_snap.to_str().expect("carousel safe snap"),
            "--tree",
            carousel_safe_tree_path.to_str().expect("carousel safe tree"),
            "--fps",
            "120",
            "--at",
            "0.22",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-carousel",
            "--layout",
            "editor-first",
            "--locale",
            locale,
        ])
        .output()
        .expect("run zonda-ui carousel safe zones");
    let carousel_safe_stderr = String::from_utf8_lossy(&carousel_safe_out.stderr);
    assert!(
        carousel_safe_out.status.success(),
        "zonda-ui carousel safe zones ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&carousel_safe_out.stdout),
        carousel_safe_stderr
    );
    let carousel_safe_tree = read_tree(&carousel_safe_tree_path);
    assert!(find_element(&carousel_safe_tree, "viewport-safe-zone-indicator").is_some());
    let carousel_safe_img = image::open(&carousel_safe_snap).expect("open carousel safe snap");
    verify_or_update_ui_golden(
        &format!("i1_ui_campaign_carousel_{locale}_golden.png"),
        &carousel_safe_snap,
        &carousel_safe_img,
    );
    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&carousel_safe_stderr)
            .expect("expected Rune frame-budget summary in carousel safe stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Campaign Pack Carousel safe-zones UI ({locale}) had frames > 8.33 ms:\n{carousel_safe_stderr}"
        );
    }

    // =========================================================================
    // Flow 3: Restore Pre-AI-Turn Time Travel Snapshot in Live zonda-ui
    //         (confirming BOTH zonda.json AND docs/*.md revert) + Re-Apply/Redo!
    // =========================================================================
    let zonda_json_path = seeded.project_dir.join(PROJECT_FILE_NAME);
    let reel_doc_path = seeded.project_dir.join(DOCS_DIR_NAME).join("reel-caption.md");
    let carousel_doc_path = seeded
        .project_dir
        .join(DOCS_DIR_NAME)
        .join("carousel-copy.md");

    // Step 3a: Open Time Travel drawer via Ctrl+Shift+P (`snapshot.open`) & Restore pre-AI-turn snapshot (row 1)!
    let restore_script = scratch.join(format!("i1_tt_restore_{locale}.json"));
    fs::write(
        &restore_script,
        r#"[
            {"t": 0.06, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.11, "type": "type", "text": "snapshot.open", "every": 0.01},
            {"t": 0.28, "type": "key", "name": "Enter"},
            {"t": 0.40, "type": "tap", "key": "time-travel-restore-1", "hold": 0.02}
        ]"#,
    )
    .expect("write tt restore script");
    let restore_tree_path = scratch.join(format!("i1_tt_restore_tree_{locale}.json"));
    let restore_out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            restore_script.to_str().expect("restore script"),
            "--tree",
            restore_tree_path.to_str().expect("restore tree"),
            "--tree-at",
            "0.36",
            "--fps",
            "120",
            "--at",
            "0.56",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            &proj_str,
            "--locale",
            locale,
        ])
        .output()
        .expect("run zonda-ui time travel restore");
    let restore_stderr = String::from_utf8_lossy(&restore_out.stderr);
    assert!(
        restore_out.status.success(),
        "zonda-ui time travel restore ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&restore_out.stdout),
        restore_stderr
    );

    let drawer_before_restore = read_tree(&scratch.join(format!("i1_tt_restore_tree_{locale}.0.json")));
    let _drawer_after_restore = read_tree(&restore_tree_path);
    assert!(
        element_text(&drawer_before_restore, "time-travel-label-0").contains("post-turn"),
        "row 0 must be post-turn snapshot"
    );
    assert!(
        element_text(&drawer_before_restore, "time-travel-label-1").contains("pre-turn"),
        "row 1 must be pre-turn snapshot"
    );

    // Confirm BOTH zonda.json AND docs/*.md reverted byte-for-byte on disk!
    assert_eq!(
        fs::read(&zonda_json_path).expect("read reverted zonda.json"),
        seeded.pre_turn_zonda_json,
        "UI Time Travel restore ({locale}) must revert zonda.json byte-for-byte to pre-AI-turn state"
    );
    assert!(
        !reel_doc_path.exists() && !carousel_doc_path.exists(),
        "UI Time Travel restore ({locale}) must remove AI-drafted docs/*.md Copy Docs"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&restore_stderr)
            .expect("expected Rune frame-budget summary in restore stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Campaign Pack Time Travel restore UI ({locale}) had frames > 8.33 ms:\n{restore_stderr}"
        );
    }

    // Step 3b: Open Time Travel drawer, click Undo (re-apply AI turn!), then Redo, then Undo!
    // Undo and Redo are enabled by the answer to the step before, so a capture waits after each.
    let reapply_script = scratch.join(format!("i1_tt_reapply_{locale}.json"));
    fs::write(
        &reapply_script,
        r#"[
            {"t": 0.06, "type": "tap", "key": "active-revision-badge", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "time-travel-undo-btn", "hold": 0.02},
            {"t": 0.30, "type": "tap", "key": "time-travel-redo-btn", "hold": 0.02},
            {"t": 0.44, "type": "tap", "key": "time-travel-undo-btn", "hold": 0.02}
        ]"#,
    )
    .expect("write tt reapply script");
    let reapply_tree_path = scratch.join(format!("i1_tt_reapply_tree_{locale}.json"));
    let reapply_out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            reapply_script.to_str().expect("reapply script"),
            "--tree",
            reapply_tree_path.to_str().expect("reapply tree"),
            "--tree-at",
            "0.26,0.40",
            "--fps",
            "120",
            "--at",
            "0.60",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            &proj_str,
            "--locale",
            locale,
        ])
        .output()
        .expect("run zonda-ui time travel reapply/redo");
    let reapply_stderr = String::from_utf8_lossy(&reapply_out.stderr);
    assert!(
        reapply_out.status.success(),
        "zonda-ui time travel reapply ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&reapply_out.stdout),
        reapply_stderr
    );
    let _reapply_tree = read_tree(&reapply_tree_path);

    // Confirm BOTH zonda.json AND docs/*.md re-applied byte-for-byte!
    assert_eq!(
        fs::read(&zonda_json_path).expect("read re-applied zonda.json"),
        seeded.post_turn_zonda_json,
        "UI Time Travel undo/re-apply ({locale}) must restore post-AI-turn zonda.json byte-for-byte"
    );
    assert_eq!(
        fs::read_to_string(&reel_doc_path).expect("read re-applied reel-caption.md"),
        seeded.reel_copy
    );
    assert_eq!(
        fs::read_to_string(&carousel_doc_path).expect("read re-applied carousel-copy.md"),
        seeded.carousel_copy
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&reapply_stderr)
            .expect("expected Rune frame-budget summary in reapply stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Campaign Pack Time Travel reapply UI ({locale}) had frames > 8.33 ms:\n{reapply_stderr}"
        );
    }

    // Re-verify source media remained strictly immutable throughout all UI runs.
    seeded
        .video_fp
        .assert_unchanged("full headless UI Campaign Pack run");
    seeded
        .image_fp
        .assert_unchanged("full headless UI Campaign Pack run");
    assert_no_symlinks_or_hardlinks(&seeded.project_dir, "full headless UI Campaign Pack run");
}

#[test]
fn headless_campaign_pack_ui_120hz_layout_palette_parity_time_travel_en_and_es() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let mock_acp_bin = ensure_mock_acp_bin();
    let mock_whisper_bin = ensure_mock_whisper_bin();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let _daemon_guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    for locale in ["en", "es"] {
        let seeded = seed_campaign_pack_via_daemon(
            &runtime_dir,
            &config_dir,
            &projects_dir,
            tmp.path(),
            &zondad_bin,
            &mock_acp_bin,
            &mock_whisper_bin,
            locale,
        );
        verify_headless_ui_campaign_for_locale(
            &ui_bin,
            &zondad_bin,
            &runtime_dir,
            &config_dir,
            &projects_dir,
            tmp.path(),
            &seeded,
            locale,
        );
    }
}
