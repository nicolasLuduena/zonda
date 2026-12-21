use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT, MCP_TOOL_RENDER_FRAME, StopReason,
    find_mock_acp_binary,
};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, CopyDoc, DOCS_DIR_NAME,
    Deliverable, EXPORTS_DIR_NAME, ExportFormat, Layer, LayerKind, LayerProperty,
    PROJECT_FILE_NAME, Page, ShaderParamValue, TextAlignment, TextStyle, Timeline, Track,
    TrackKind, Transform2D, eval_deliverable_at, load_project_dir,
    load_transcript_asset, resolve_smart_media_path, sha256_file,
};
use zonda_engine::{ProjectEngine, SnapshotKind};
use zonda_media::{
    ColorRange, ColorSpace, ExportJobState, decode_audio_pcm_48k_stereo, decode_frame_at,
    probe_audio, probe_video,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyShaderFilterOptions, BUILTIN_BRAND_KIT_STUDIO_ID,
    BUILTIN_WHISPER_TOOL_ID, CAPTION_STYLE_WORD_HIGHLIGHT_ID, MEDIA_TOOL_MANIFEST_FILE_NAME,
    MediaToolKind, MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION,
    PLUGINS_DIR_NAME, PRESET_ID_4_5, PRESET_ID_9_16, PluginRegistry, PluginSource,
    SHADER_FILTER_COLOR_GRADE_ID, SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER,
    SKILL_ID_VISUAL_BRAND_QA, ShaderFilterTarget, brand_kit_color_variable_id,
    brand_kit_font_variable_id, find_mock_whisper_binary, read_applied_brand_kit,
    read_applied_caption_styles, read_applied_platform_preset,
};
use zonda_proto::{Command as ProtoCommand, Transaction};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, Yuv420pPlaneData, YuvColorRange, YuvColorSpace,
    compare_rgba_images, decode_png_bytes, inspect_pdf_bytes, yuv_layer_cache_key,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, ExportJobRecord,
    ExportStartRequest, ImportMediaRequest, PROJECT_LOCALE_EXT_NAMESPACE, TranscribeMediaRequest,
    WsEventStream, WsServerMessage, start_daemon,
};

const REEL_EXPORT_WIDTH: u32 = 360;
const REEL_EXPORT_HEIGHT: u32 = 640;
const CAROUSEL_EXPORT_WIDTH: u32 = 384;
const CAROUSEL_EXPORT_HEIGHT: u32 = 480;
const QA_REEL_TICKS_MS: i64 = 300;
const QA_REEL_LATE_MS: i64 = 650;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below workspace root")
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

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn ensure_workspace_bin(package: &str, bin_name: &str) -> PathBuf {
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

    let mut cmd = ProcessCommand::new("cargo");
    cmd.args(["build", "--package", package, "--bin", bin_name])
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

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        ensure_workspace_bin("zonda-acp", "zonda-mock-acp")
    })
    .clone()
}

fn ensure_mock_whisper_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_whisper_binary() {
            return found;
        }
        ensure_workspace_bin("zonda-plugin", "zonda-mock-whisper")
    })
    .clone()
}

fn ensure_zonda_cli_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_bin("zonda", "zonda"))
        .clone()
}

struct SourceFingerprint {
    path: PathBuf,
    sha256: String,
    mtime: SystemTime,
}

impl SourceFingerprint {
    fn capture(path: &Path) -> Self {
        let sha256 = sha256_file(path).expect("compute source sha256");
        let meta = fs::metadata(path).expect("read source metadata");
        let mtime = meta.modified().expect("read source mtime");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                meta.nlink(),
                1,
                "source media `{}` must start with nlink == 1",
                path.display()
            );
        }
        Self {
            path: path.to_path_buf(),
            sha256,
            mtime,
        }
    }

    fn assert_unchanged(&self, stage: &str) {
        let current_sha = sha256_file(&self.path).expect("recompute source sha256");
        assert_eq!(
            current_sha,
            self.sha256,
            "source media `{}` SHA-256 changed after {stage}",
            self.path.display()
        );
        let sym_meta = fs::symlink_metadata(&self.path).expect("symlink_metadata");
        assert!(
            !sym_meta.file_type().is_symlink(),
            "source media `{}` became a symlink after {stage}",
            self.path.display()
        );
        let current_mtime = sym_meta.modified().expect("re-read source mtime");
        assert_eq!(
            current_mtime,
            self.mtime,
            "source media `{}` mtime changed after {stage}",
            self.path.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                sym_meta.nlink(),
                1,
                "source media `{}` hardlink count changed (nlink={}) after {stage}",
                self.path.display(),
                sym_meta.nlink()
            );
        }
    }
}

fn assert_no_symlinks_or_hardlinks_in_tree(root: &Path, stage: &str) {
    fn visit(dir: &Path, stage: &str) {
        for entry in fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).expect("symlink_metadata");
            assert!(
                !meta.file_type().is_symlink(),
                "forbidden symlink created at `{}` ({stage})",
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
                        "forbidden hardlink created at `{}` (nlink={}, {stage})",
                        path.display(),
                        meta.nlink()
                    );
                }
            }
        }
    }
    visit(root, stage);
}

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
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
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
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

fn assert_non_blank_image(img: &RgbaImageBuffer, label: &str) {
    assert!(img.width > 0 && img.height > 0, "{label}: empty dimensions");
    let (chunks, _) = img.pixels.as_chunks::<4>();
    let first = chunks[0];
    let has_variation = chunks.iter().any(|px| *px != first);
    let has_opaque = chunks.iter().any(|px| px[3] > 0);
    assert!(has_opaque, "{label}: rendered image is fully transparent");
    assert!(has_variation, "{label}: rendered image is blank/uniform");
}

fn count_brand_ember_accent_pixels(img: &RgbaImageBuffer) -> usize {
    // Studio Ember primary crimson (#E62D3A) or warm amber (#F4A261) pixels.
    img.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| {
            let (r, g, b) = (px[0], px[1], px[2]);
            (r >= 170 && g <= 90 && b <= 90) || (r >= 180 && g >= 110 && b <= 130)
        })
        .count()
}

fn write_mock_whisper_manifest(project_dir: &Path, mock_whisper: &Path) {
    let manifest_dir = project_dir.join(PLUGINS_DIR_NAME).join("whisper-mock");
    fs::create_dir_all(&manifest_dir).expect("create whisper-mock plugin dir");
    let manifest = MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_WHISPER_TOOL_ID.to_string(),
        name: "Campaign Mock Whisper".to_string(),
        version: "0.1.0".to_string(),
        description: Some("Deterministic Whisper CLI mock for Campaign Pack E2E".to_string()),
        kind: MediaToolKind::Transcribe,
        binary: mock_whisper.to_string_lossy().into_owned(),
        args_template: vec![
            "--audio".to_string(),
            "{audio_path}".to_string(),
            "--language".to_string(),
            "{language}".to_string(),
        ],
        timeout_ms: 15_000,
        max_output_bytes: 1024 * 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    };
    fs::write(
        manifest_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        serde_json::to_string_pretty(&manifest).expect("serialize whisper manifest"),
    )
    .expect("write whisper manifest");
}

async fn wait_for_ws_turn_completion(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> (Vec<AgentEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_diff = false;
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
            .await
            .expect("timed out waiting for WS turn completion")
            .expect("WS closed before turn completion")
            .expect("WS decode");
        match msg {
            WsServerMessage::Diff { project_dir, .. } if project_dir == expected_project => {
                saw_diff = true;
            }
            WsServerMessage::AgentEvent {
                project_dir,
                thread_id,
                turn_id,
                event,
                ..
            } if project_dir == expected_project
                && thread_id == expected_thread
                && turn_id == expected_turn =>
            {
                let done = matches!(
                    event,
                    AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
                );
                events.push(event);
                if done {
                    return (events, saw_diff);
                }
            }
            _ => {}
        }
    }
}

async fn wait_for_export_completion(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_job_id: &str,
) -> ExportJobRecord {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(45), ws.next_message())
            .await
            .expect("timed out waiting for export completion")
            .expect("WS closed before export completion")
            .expect("WS decode");
        if let WsServerMessage::ExportJobEvent {
            project_dir, job, ..
        } = msg
            && project_dir == expected_project
            && job.job_id == expected_job_id
            && job.progress.is_terminal()
        {
            return job;
        }
    }
}

fn verify_or_update_golden(golden_name: &str, actual: &RgbaImageBuffer, exact_only: bool) {
    let golden_path = repo_root()
        .join("tests")
        .join("snapshots")
        .join(golden_name);
    if should_update_goldens() {
        let bytes = zonda_render::encode_png_bytes(actual).expect("encode golden png");
        fs::write(&golden_path, bytes).expect("write golden png");
    }
    assert!(
        golden_path.is_file(),
        "missing frozen golden at {}",
        golden_path.display()
    );
    let golden =
        decode_png_bytes(&fs::read(&golden_path).expect("read golden png")).expect("decode golden");
    let metrics = compare_rgba_images(actual, &golden).expect("compare against golden");
    if exact_only {
        assert_eq!(
            metrics.max_channel_delta, 0,
            "golden `{golden_name}` exact pixel mismatch (max_delta={})",
            metrics.max_channel_delta
        );
    } else {
        assert!(
            metrics.max_channel_delta <= 2 || metrics.psnr_db >= 45.0,
            "golden `{golden_name}` drifted: max_delta={}/255, psnr={:.2} dB",
            metrics.max_channel_delta,
            metrics.psnr_db
        );
    }
}

struct CampaignLocaleCopy {
    locale: &'static str,
    project_name: &'static str,
    carousel_slide1_title: &'static str,
    carousel_slide2_title: &'static str,
    reel_copy_doc: &'static str,
    carousel_copy_doc: &'static str,
    expected_transcript_substrings: &'static [&'static str],
}

const EN_COPY: CampaignLocaleCopy = CampaignLocaleCopy {
    locale: "en",
    project_name: "Campaign Pack EN",
    carousel_slide1_title: "ZONDA STUDIO",
    carousel_slide2_title: "LOCAL CREATIVE FLOW",
    reel_copy_doc: "# Launch Reel Caption\n\nShip 9:16 captioned reels locally with deterministic Brand Kit framing.\n\n#zonda #creative #reels\n",
    carousel_copy_doc: "# Launch Carousel Copy\n\n- Slide 1: Studio Ember visual identity\n- Slide 2: Fast local export parity\n",
    expected_transcript_substrings: &["Hello", "Zonda", "captions"],
};

const ES_COPY: CampaignLocaleCopy = CampaignLocaleCopy {
    locale: "es",
    project_name: "Campaña Estudio ES",
    carousel_slide1_title: "¡ACCIÓN RÁPIDA!",
    carousel_slide2_title: "¿MÚSICA Y DISEÑO? ¡SÍ!",
    reel_copy_doc: "# Descripción del Reel\n\n¡Hola niño! Acción rápida en días de música: ¿qué creamos hoy con Zonda?\n\n#zonda #creatividad #reels\n",
    carousel_copy_doc: "# Texto del Carrusel\n\n- Diapositiva 1: Acción rápida con identidad visual\n- Diapositiva 2: ¿Música y diseño? ¡Sí, áéíóúñ¿¡!\n",
    expected_transcript_substrings: &["¡Hola", "niño,", "acción", "rápida,", "días", "música", "¿qué?"],
};

fn build_campaign_pack_agent_transaction(
    pre_turn_project: &zonda_doc::Project,
    caption_track_id: &str,
    copy: &CampaignLocaleCopy,
) -> Transaction {
    let registry = PluginRegistry::discover(None, None).expect("builtin plugin registry");

    // 1. WGSL filter (`color-grade`) applied to the 9:16 Reel video clip.
    let mut filter_params = BTreeMap::new();
    filter_params.insert("contrast".to_string(), ShaderParamValue::Float(1.18));
    filter_params.insert("saturation".to_string(), ShaderParamValue::Float(1.12));
    let mut commands = registry
        .apply_shader_filter_commands(
            SHADER_FILTER_COLOR_GRADE_ID,
            pre_turn_project,
            &ApplyShaderFilterOptions {
                target: ShaderFilterTarget::TrackClip {
                    composition_id: "comp-reel".to_string(),
                    track_id: "track-video".to_string(),
                    clip_id: "clip-video-main".to_string(),
                },
                binding_id: Some("filter-reel-grade".to_string()),
                params: filter_params,
            },
        )
        .expect("build WGSL filter commands");

    // 2. Animated caption style (`word-highlight`) applied to the Whisper caption track.
    let caption_cmds = registry
        .apply_caption_style_commands(
            CAPTION_STYLE_WORD_HIGHLIGHT_ID,
            pre_turn_project,
            &ApplyCaptionStyleOptions {
                composition_id: "comp-reel".to_string(),
                track_id: caption_track_id.to_string(),
                clip_ids: None,
            },
        )
        .expect("build animated caption style commands");
    commands.extend(caption_cmds);

    // 3. Multi-page static 4:5 carousel Composition + Deliverable bound to Brand Kit tokens.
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
                                text: copy.carousel_slide1_title.to_string(),
                                language: copy.locale.to_string(),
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
                    layers: vec![
                        Layer {
                            id: "layer-badge-quad".to_string(),
                            name: "Badge Graphic".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 0.95,
                            transform: Transform2D {
                                x: 540.0,
                                y: 420.0,
                                scale_x: 12.0,
                                scale_y: 12.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-hero-quad".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-slide2-headline".to_string(),
                            name: "Slide 2 Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 540.0,
                                y: 940.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: copy.carousel_slide2_title.to_string(),
                                language: copy.locale.to_string(),
                                style: TextStyle {
                                    font_family: "Liberation Sans".to_string(),
                                    font_size: 72.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(860.0),
                                },
                            },
                        },
                    ],
                },
            ],
        },
    };
    commands.push(ProtoCommand::CreateComposition {
        composition: carousel_comp,
    });
    commands.push(ProtoCommand::CreateDeliverable {
        deliverable: Deliverable {
            id: "deliv-carousel".to_string(),
            name: "Campaign Carousel".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Png,
            width: CAROUSEL_EXPORT_WIDTH,
            height: CAROUSEL_EXPORT_HEIGHT,
            copy_docs: Vec::new(),
        },
    });

    // Apply 4:5 Platform Preset (safe-zone overlays + dimensions) to `comp-carousel`.
    let preset_cmds = registry
        .apply_platform_preset_commands(PRESET_ID_4_5, "comp-carousel")
        .expect("build 4:5 preset commands");
    commands.extend(preset_cmds);

    // Bind carousel headline colors directly to Brand Kit Core Variables (`brand.color.primary` & `brand.color.accent`).
    let primary_var = brand_kit_color_variable_id("primary").expect("primary id");
    let accent_var = brand_kit_color_variable_id("accent").expect("accent id");
    commands.push(ProtoCommand::BindLayerVariable {
        composition_id: "comp-carousel".to_string(),
        page_id: "slide-1".to_string(),
        layer_id: "layer-slide1-headline".to_string(),
        property: LayerProperty::TextColor,
        variable_id: Some(primary_var),
    });
    commands.push(ProtoCommand::BindLayerVariable {
        composition_id: "comp-carousel".to_string(),
        page_id: "slide-2".to_string(),
        layer_id: "layer-slide2-headline".to_string(),
        property: LayerProperty::TextColor,
        variable_id: Some(accent_var),
    });

    // 4. Draft attached Markdown Copy Docs (`docs/reel-caption.md`, `docs/carousel-copy.md`).
    commands.push(ProtoCommand::CreateCopyDoc {
        deliverable_id: "deliv-reel".to_string(),
        copy_doc: CopyDoc {
            id: "copy-reel".to_string(),
            title: "Reel Caption".to_string(),
            path: "docs/reel-caption.md".to_string(),
            language: Some(copy.locale.to_string()),
        },
        content: copy.reel_copy_doc.to_string(),
    });
    commands.push(ProtoCommand::CreateCopyDoc {
        deliverable_id: "deliv-carousel".to_string(),
        copy_doc: CopyDoc {
            id: "copy-carousel".to_string(),
            title: "Carousel Copy".to_string(),
            path: "docs/carousel-copy.md".to_string(),
            language: Some(copy.locale.to_string()),
        },
        content: copy.carousel_copy_doc.to_string(),
    });

    Transaction::new(
        format!("ACP Campaign Pack build ({})", copy.locale),
        commands,
    )
    .expect("construct valid Campaign Pack transaction")
}

#[allow(clippy::too_many_arguments)]
async fn run_campaign_pack_for_locale(
    client: &DaemonClient,
    config_dir: &Path,
    projects_dir: &Path,
    scratch_root: &Path,
    mock_acp: &Path,
    mock_whisper: &Path,
    zonda_cli: &Path,
    copy: &CampaignLocaleCopy,
) -> (RgbaImageBuffer, RgbaImageBuffer) {
    let locale = copy.locale;
    let src_dir = scratch_root.join(format!("sources-{locale}"));
    fs::create_dir_all(&src_dir).expect("create external source dir");
    let src_video = src_dir.join("campaign_source_av.mp4");
    let src_image = src_dir.join("campaign_hero_quad.png");
    fs::copy(fixture_av_mp4(), &src_video).expect("copy source video fixture");
    fs::copy(fixture_quad_png(), &src_image).expect("copy source image fixture");

    let video_fp = SourceFingerprint::capture(&src_video);
    let image_fp = SourceFingerprint::capture(&src_image);

    // 1. Create local Project via zondad and configure BCP-47 locale in Project.ext.
    let created = client
        .new_project(copy.project_name, None, Some(config_dir), Some(projects_dir))
        .await
        .expect("create campaign pack project");
    let project_dir = fs::canonicalize(PathBuf::from(&created.project_dir))
        .expect("canonicalize created project");
    let project_str = project_dir.to_string_lossy().into_owned();

    let locale_tx = Transaction::single(
        format!("Set locale {locale}"),
        ProtoCommand::SetProjectExt {
            namespace: PROJECT_LOCALE_EXT_NAMESPACE.to_string(),
            value: Some(json!(locale)),
        },
    )
    .expect("locale tx");
    client
        .dispatch_tx(&project_dir, locale_tx)
        .await
        .expect("commit locale tx");

    // 2. Register deterministic external-process Whisper tool plugin and reload plugins.
    write_mock_whisper_manifest(&project_dir, mock_whisper);
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(config_dir))
        .await
        .expect("reload plugins");
    let whisper_tool = reloaded
        .media_tools
        .iter()
        .find(|t| t.tool.id == BUILTIN_WHISPER_TOOL_ID)
        .expect("mock whisper media tool must appear after reload");
    assert_eq!(whisper_tool.source, PluginSource::ProjectLocal);

    // 3. Activate starter Brand Kit (`zonda.brand.studio-ember`) via zondad -> Core Variables + ext.
    let _brand_tx = client
        .apply_brand_kit(&project_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(config_dir))
        .await
        .expect("apply starter brand kit");

    let (_, after_brand) = load_project_dir(&project_dir).expect("load project after brand kit");
    let applied_brand = read_applied_brand_kit(&after_brand)
        .expect("read applied brand kit")
        .expect("brand kit metadata must exist in Project.ext");
    assert_eq!(applied_brand.brand_kit_id, BUILTIN_BRAND_KIT_STUDIO_ID);
    let primary_key = brand_kit_color_variable_id("primary").expect("primary key");
    let heading_key = brand_kit_font_variable_id("heading").expect("heading key");
    assert!(
        after_brand.variables.contains_key(primary_key.as_str()),
        "Brand Kit must populate Core Variable `{primary_key}`"
    );
    assert!(
        after_brand.variables.contains_key(heading_key.as_str()),
        "Brand Kit must populate Core Variable `{heading_key}`"
    );

    // 4. Smart Media Import for both sample video + sample image via zondad.
    let imported_video = client
        .import_media(&ImportMediaRequest {
            project_dir: project_str.clone(),
            source_path: src_video.to_string_lossy().into_owned(),
            media_id: Some("media-reel-av".to_string()),
            asset_file_name: Some("campaign_reel.mp4".to_string()),
            is_ai_generated: false,
        })
        .await
        .expect("smart media import video");
    let imported_image = client
        .import_media(&ImportMediaRequest {
            project_dir: project_str.clone(),
            source_path: src_image.to_string_lossy().into_owned(),
            media_id: Some("media-hero-quad".to_string()),
            asset_file_name: Some("campaign_hero.png".to_string()),
            is_ai_generated: false,
        })
        .await
        .expect("smart media import image");
    assert_eq!(imported_video.media.id, "media-reel-av");
    assert_eq!(imported_image.media.id, "media-hero-quad");
    video_fp.assert_unchanged("Smart Media Import");
    image_fp.assert_unchanged("Smart Media Import");
    assert_no_symlinks_or_hardlinks_in_tree(&project_dir, "Smart Media Import");

    // 5. Create initial timed Reel Composition + Deliverable + apply 9:16 Platform Preset.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let reel_dur = imported_video
        .media
        .duration
        .filter(|d| *d > Ticks::ZERO)
        .unwrap_or(one_sec);
    let seed_reel_tx = Transaction::new(
        "Seed timed Reel composition",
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
    .expect("seed reel tx");
    client
        .dispatch_tx(&project_dir, seed_reel_tx)
        .await
        .expect("commit seed reel tx");

    // Also attach an explicit audio track referencing `media-reel-av` so MP4 export carries AAC audio.
    let (_, mut project_with_audio) = load_project_dir(&project_dir).expect("load project");
    project_with_audio.audio_tracks.insert(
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
        "Attach explicit audio track",
        ProtoCommand::RestoreDocument {
            document: Box::new(project_with_audio),
            copy_docs: BTreeMap::new(),
        },
    )
    .expect("audio tx");
    client
        .dispatch_tx(&project_dir, audio_tx)
        .await
        .expect("commit audio track tx");

    client
        .apply_platform_preset(&project_dir, "comp-reel", PRESET_ID_9_16, Some(config_dir))
        .await
        .expect("apply 9:16 platform preset");

    let (_, after_preset) = load_project_dir(&project_dir).expect("load after 9:16 preset");
    let reel_preset = read_applied_platform_preset(&after_preset, "comp-reel")
        .expect("read applied 9:16 preset")
        .expect("9:16 preset metadata must be present");
    assert_eq!(reel_preset.aspect_ratio, "9:16");
    assert_eq!((reel_preset.width, reel_preset.height), (1080, 1920));

    // 6. External-process Whisper tool transcription (`en` / `es`) -> word-level exact-tick captions.
    let transcribe_resp = client
        .transcribe_media(&TranscribeMediaRequest {
            project_dir: project_str.clone(),
            composition_id: "comp-reel".to_string(),
            media_id: Some("media-reel-av".to_string()),
            source_path: None,
            language: locale.to_string(),
            tool_id: Some(BUILTIN_WHISPER_TOOL_ID.to_string()),
            model_path: None,
            transcript_id: Some(format!("transcript-{locale}")),
            track_id: Some("track-captions".to_string()),
            track_name: Some("Whisper Captions".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("run external-process Whisper transcription");
    assert_eq!(transcribe_resp.track_id, "track-captions");
    assert!(
        transcribe_resp.clip_count >= 4,
        "expected word-level caption clips for `{locale}`, got {}",
        transcribe_resp.clip_count
    );

    let transcript_doc =
        load_transcript_asset(&project_dir, &transcribe_resp.transcript.asset_path)
            .expect("load persisted transcript document");
    assert_eq!(transcript_doc.language, locale);
    let combined_words: String = transcript_doc
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for expected in copy.expected_transcript_substrings {
        assert!(
            combined_words.contains(expected),
            "transcript ({locale}) missing `{expected}`, got `{combined_words}`"
        );
    }
    if locale == "es" {
        for ch in ['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', '¡'] {
            assert!(
                combined_words.contains(ch),
                "es Whisper transcript must contain `{ch}`, got `{combined_words}`"
            );
        }
    }
    video_fp.assert_unchanged("Whisper transcription");
    image_fp.assert_unchanged("Whisper transcription");

    // Capture exact pre-AI-turn disk state for Time Travel Snapshot verification.
    let zonda_json_path = project_dir.join(PROJECT_FILE_NAME);
    let pre_turn_zonda_json = fs::read(&zonda_json_path).expect("read pre-turn zonda.json");
    let (_, pre_turn_project) = load_project_dir(&project_dir).expect("load pre-turn project");

    // 7. Scripted ACP agent turn receiving active Skills + Brand Kit context and calling Zonda's MCP server.
    let agent_tx =
        build_campaign_pack_agent_transaction(&pre_turn_project, &transcribe_resp.track_id, copy);
    let qa_reel_tick = Ticks::from_millis(QA_REEL_TICKS_MS)
        .expect("300ms ticks")
        .as_i64();

    let script_path = scratch_root.join(format!("acp_campaign_script_{locale}.json"));
    let script_payload = json!({
        "require_context": {
            "locale": locale,
            "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID,
            "required_skills": [
                SKILL_ID_HOOK_WRITER,
                SKILL_ID_REPURPOSER,
                SKILL_ID_VISUAL_BRAND_QA
            ]
        },
        "steps": [
            {
                "id": "inspect-proj",
                "title": "Inspect Campaign Project",
                "kind": "read",
                "tool": MCP_TOOL_INSPECT_PROJECT,
                "arguments": { "project_dir": "$CWD" }
            },
            {
                "id": "inspect-tx",
                "title": "Inspect Whisper Transcript",
                "kind": "read",
                "tool": MCP_TOOL_INSPECT_TRANSCRIPT,
                "arguments": {
                    "project_dir": "$CWD",
                    "media_id": "media-reel-av"
                }
            },
            {
                "id": "author-campaign-pack",
                "title": "Cut 9:16 Reel with WGSL + Captions, Carousel 4:5, and Copy Docs",
                "kind": "edit",
                "tool": MCP_TOOL_DISPATCH_TRANSACTION,
                "arguments": {
                    "project_dir": "$CWD",
                    "transaction": agent_tx
                }
            },
            {
                "id": "qa-reel-clean",
                "title": "Visual QA render_frame Reel (clean)",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-reel",
                    "target": { "kind": "tick", "ticks": qa_reel_tick },
                    "show_safe_zones": false
                }
            },
            {
                "id": "qa-reel-safe-zones",
                "title": "Visual QA render_frame Reel (safe zones)",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-reel",
                    "target": { "kind": "tick", "ticks": qa_reel_tick },
                    "show_safe_zones": true
                }
            },
            {
                "id": "qa-carousel-p0",
                "title": "Visual QA render_frame Carousel slide 1",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-carousel",
                    "target": { "kind": "page", "page_index": 0 },
                    "show_safe_zones": false
                }
            },
            {
                "id": "qa-carousel-p1",
                "title": "Visual QA render_frame Carousel slide 2",
                "kind": "read",
                "tool": MCP_TOOL_RENDER_FRAME,
                "arguments": {
                    "project_dir": "$CWD",
                    "deliverable_id": "deliv-carousel",
                    "target": { "kind": "page", "page_index": 1 },
                    "show_safe_zones": false
                }
            }
        ]
    });
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&script_payload).expect("serialize acp script"),
    )
    .expect("write acp script");

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect WS");
    let hello = ws.next_message().await.expect("ws open").expect("hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let thread_id = format!("campaign-pack-{locale}");
    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project_str.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some(thread_id.clone()),
            title: Some(format!("Campaign Pack AI Turn ({locale})")),
            program: Some(mock_acp.to_string_lossy().into_owned()),
            args: Some(vec![
                "--script".to_string(),
                script_path.to_string_lossy().into_owned(),
            ]),
        })
        .await
        .expect("start scripted ACP chat thread");
    assert_eq!(started.thread.id, thread_id);

    let turn = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: project_str.clone(),
            thread_id: thread_id.clone(),
            prompt: format!("[mcp-script] Build complete {locale} Campaign Pack and self-check"),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send scripted ACP prompt");

    let (turn_events, saw_ws_diff) =
        wait_for_ws_turn_completion(&mut ws, &project_str, &thread_id, &turn.turn_id).await;
    assert!(
        turn_events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            }
        )),
        "scripted ACP turn ({locale}) must complete with EndTurn, got: {turn_events:?}"
    );
    assert!(
        saw_ws_diff,
        "scripted ACP MCP dispatch_transaction must emit live WsServerMessage::Diff"
    );

    // Extract the QA render_frame PNG output paths recorded by the ACP agent turn.
    let persisted_thread = client
        .get_chat_thread(&project_dir, &thread_id)
        .await
        .expect("load persisted chat thread");
    let qa_paths: BTreeMap<String, PathBuf> = persisted_thread
        .thread
        .turns
        .iter()
        .flat_map(|t| t.steps.iter())
        .filter_map(|tc| {
            let out = tc.raw_output.as_ref()?;
            let renders = out.get("renders")?.as_array()?;
            let first = renders.first()?;
            let path_str = first.get("output_path")?.as_str()?;
            Some((tc.title.clone(), PathBuf::from(path_str)))
        })
        .collect();
    let qa_reel_clean_path = qa_paths
        .get("Visual QA render_frame Reel (clean)")
        .expect("missing clean Reel render_frame QA output")
        .clone();
    let qa_reel_safe_path = qa_paths
        .get("Visual QA render_frame Reel (safe zones)")
        .expect("missing safe-zones Reel render_frame QA output")
        .clone();
    let qa_carousel_p0_path = qa_paths
        .get("Visual QA render_frame Carousel slide 1")
        .expect("missing Carousel slide 1 render_frame QA output")
        .clone();
    let qa_carousel_p1_path = qa_paths
        .get("Visual QA render_frame Carousel slide 2")
        .expect("missing Carousel slide 2 render_frame QA output")
        .clone();

    let qa_reel_clean_img =
        decode_png_bytes(&fs::read(&qa_reel_clean_path).expect("read qa reel clean"))
            .expect("decode qa reel clean");
    let qa_reel_safe_img =
        decode_png_bytes(&fs::read(&qa_reel_safe_path).expect("read qa reel safe"))
            .expect("decode qa reel safe");
    assert_eq!(
        (qa_reel_clean_img.width, qa_reel_clean_img.height),
        (REEL_EXPORT_WIDTH, REEL_EXPORT_HEIGHT)
    );
    assert_ne!(
        qa_reel_clean_img.pixels, qa_reel_safe_img.pixels,
        "safe-zone guide overlay must visibly draw on top of the Reel QA render"
    );
    assert_non_blank_image(&qa_reel_clean_img, "qa reel clean");

    // Verify post-AI-turn project document and Copy Docs.
    let post_turn_zonda_json = fs::read(&zonda_json_path).expect("read post-turn zonda.json");
    assert_ne!(post_turn_zonda_json, pre_turn_zonda_json);
    let reel_doc_path = project_dir.join(DOCS_DIR_NAME).join("reel-caption.md");
    let carousel_doc_path = project_dir.join(DOCS_DIR_NAME).join("carousel-copy.md");
    assert_eq!(
        fs::read_to_string(&reel_doc_path).expect("read reel-caption.md"),
        copy.reel_copy_doc
    );
    assert_eq!(
        fs::read_to_string(&carousel_doc_path).expect("read carousel-copy.md"),
        copy.carousel_copy_doc
    );

    let (_, post_turn_project) = load_project_dir(&project_dir).expect("load post-turn project");
    let applied_captions = read_applied_caption_styles(&post_turn_project)
        .expect("read caption styles ext")
        .expect("animated caption style must be applied");
    assert!(
        applied_captions
            .tracks
            .get("comp-reel")
            .and_then(|tracks| tracks.get("track-captions"))
            .is_some(),
        "caption track style missing from applied caption styles"
    );
    let applied_carousel_preset = read_applied_platform_preset(&post_turn_project, "comp-carousel")
        .expect("read carousel 4:5 preset")
        .expect("4:5 preset metadata missing on comp-carousel");
    assert_eq!(applied_carousel_preset.aspect_ratio, "4:5");

    // 8. Verify automatic pre-turn and post-turn Time Travel Snapshots + atomic restore & re-apply/redo!
    let snap_list = client
        .list_time_travel_snapshots(&project_dir)
        .await
        .expect("list snapshots after ACP turn");
    assert_eq!(
        snap_list.snapshots.len(),
        2,
        "expected automatic pre-turn and post-turn snapshots, got: {:?}",
        snap_list.snapshots
    );
    let post_snap = &snap_list.snapshots[0];
    let pre_snap = &snap_list.snapshots[1];
    assert_eq!(post_snap.kind, SnapshotKind::Auto);
    assert_eq!(pre_snap.kind, SnapshotKind::Auto);
    assert!(pre_snap.label.contains("pre-turn"));
    assert!(post_snap.label.contains("post-turn"));

    // Confirm ProjectEngine on disk observes the identical .zonda/history.db snapshots.
    let direct_engine = ProjectEngine::open(&project_dir).expect("open ProjectEngine");
    assert_eq!(
        direct_engine.list_snapshots().expect("list direct snaps"),
        snap_list.snapshots
    );

    // Restore pre-AI-turn snapshot -> BOTH zonda.json AND docs/*.md must revert atomically!
    let _restore_resp = client
        .restore_time_travel_snapshot(&project_dir, &pre_snap.snapshot_id)
        .await
        .expect("restore pre-AI-turn snapshot");
    assert_eq!(
        fs::read(&zonda_json_path).expect("read reverted zonda.json"),
        pre_turn_zonda_json,
        "restoring pre-AI-turn snapshot must revert zonda.json byte-for-byte"
    );
    assert!(
        !reel_doc_path.exists() && !carousel_doc_path.exists(),
        "restoring pre-AI-turn snapshot must remove AI-created docs/*.md files"
    );

    // Undo the restore -> re-applies BOTH zonda.json AND docs/*.md deterministically!
    let _undo_restore = client
        .undo(&project_dir)
        .await
        .expect("undo snapshot restore to re-apply AI turn");
    assert_eq!(
        fs::read(&zonda_json_path).expect("read re-applied zonda.json"),
        post_turn_zonda_json,
        "undoing restore must re-apply zonda.json byte-for-byte"
    );
    assert_eq!(
        fs::read_to_string(&reel_doc_path).expect("read re-applied reel-caption.md"),
        copy.reel_copy_doc
    );
    assert_eq!(
        fs::read_to_string(&carousel_doc_path).expect("read re-applied carousel-copy.md"),
        copy.carousel_copy_doc
    );

    // Redo -> reverts again, then Undo -> brings Campaign Pack back for parity exports.
    let _redo_restore = client.redo(&project_dir).await.expect("redo restore");
    assert_eq!(
        fs::read(&zonda_json_path).expect("read redone zonda.json"),
        pre_turn_zonda_json
    );
    assert!(!reel_doc_path.exists() && !carousel_doc_path.exists());

    let _reapply = client
        .undo(&project_dir)
        .await
        .expect("undo redo to restore post-AI-turn Campaign Pack");
    assert_eq!(
        fs::read(&zonda_json_path).expect("read final zonda.json"),
        post_turn_zonda_json
    );
    assert_eq!(
        fs::read_to_string(&reel_doc_path).expect("read final reel-caption.md"),
        copy.reel_copy_doc
    );
    assert_eq!(
        fs::read_to_string(&carousel_doc_path).expect("read final carousel-copy.md"),
        copy.carousel_copy_doc
    );
    video_fp.assert_unchanged("Time Travel restore and redo");
    image_fp.assert_unchanged("Time Travel restore and redo");

    // 9. Parity-verified exports via zondad Export Jobs: 9:16 MP4 (H.264 + AAC), static PNG, static PDF.
    let mp4_start = client
        .start_export(&ExportStartRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-reel".to_string(),
            format: Some(ExportFormat::Mp4),
            output_name: Some(format!("campaign-reel-{locale}.mp4")),
        })
        .await
        .expect("start MP4 export job");
    let mp4_job = wait_for_export_completion(&mut ws, &project_str, &mp4_start.job.job_id).await;
    assert_eq!(
        mp4_job.progress.state,
        ExportJobState::Completed,
        "MP4 export ({locale}) failed: {:?}",
        mp4_job.progress.error
    );
    assert_eq!(mp4_job.output_paths.len(), 1);
    let mp4_path = PathBuf::from(&mp4_job.output_paths[0]);
    assert!(mp4_path.is_file(), "missing exported MP4 at {}", mp4_path.display());

    // Verify playable 9:16 H.264 video stream + valid AAC audio stream.
    let video_probe = probe_video(&mp4_path).expect("probe exported MP4 video");
    assert_eq!(video_probe.width, REEL_EXPORT_WIDTH);
    assert_eq!(video_probe.height, REEL_EXPORT_HEIGHT);
    assert_eq!(video_probe.codec_name, "h264");
    assert!(video_probe.is_yuv420p);
    assert_eq!(video_probe.frame_rate, FrameRate::FPS_30);
    assert_eq!(video_probe.frame_count, 30);
    let frame_tick = FrameRate::FPS_30
        .ticks_per_frame()
        .expect("ticks/frame")
        .as_i64();
    assert!(
        (video_probe.duration.as_i64() - reel_dur.as_i64()).abs() <= frame_tick,
        "exported MP4 duration {} drifted from expected {}",
        video_probe.duration.as_i64(),
        reel_dur.as_i64()
    );

    let audio_probe = probe_audio(&mp4_path).expect("probe exported MP4 AAC audio stream");
    assert_eq!(audio_probe.codec_name, "aac");
    assert!(audio_probe.sample_rate > 0 && audio_probe.channels >= 1);
    let decoded_pcm =
        decode_audio_pcm_48k_stereo(&mp4_path).expect("decode exported MP4 AAC audio");
    assert!(
        decoded_pcm.frame_count() >= 40_000,
        "expected ~1s of decoded stereo 48kHz audio, got {} frames",
        decoded_pcm.frame_count()
    );
    let peak_amp = decoded_pcm
        .samples
        .iter()
        .fold(0.0_f32, |acc, s| acc.max(s.abs()));
    assert!(
        peak_amp > 0.01,
        "exported AAC audio stream must contain non-silent audio signal (peak={peak_amp})"
    );

    // Compare decoded MP4 frames at t = 300ms & t = 650ms against lossless QA/golden PNGs (PSNR >= 32 dB).
    let decoded_300 = decode_frame_at(
        &mp4_path,
        Ticks::from_millis(QA_REEL_TICKS_MS).expect("300ms"),
    )
    .expect("decode mp4 frame at 300ms");
    let decoded_300_rgba = RgbaImageBuffer::new(
        decoded_300.width,
        decoded_300.height,
        decoded_300.to_rgba8().expect("to_rgba8 300ms"),
    )
    .expect("rgba 300ms");
    assert_non_blank_image(&decoded_300_rgba, "decoded mp4 300ms");

    let mp4_vs_qa =
        compare_rgba_images(&qa_reel_clean_img, &decoded_300_rgba).expect("compare mp4 vs qa");
    assert!(
        mp4_vs_qa.psnr_db >= 32.0,
        "decoded MP4 frame ({locale}, 300ms) PSNR {:.2} dB < 32.0 dB vs render_frame QA PNG",
        mp4_vs_qa.psnr_db
    );

    // Check golden PNG for the lossless Reel frame & verify decoded MP4 >= 32 dB vs frozen golden!
    let reel_golden_name = format!("i1_reel_frame_{locale}_golden.png");
    verify_or_update_golden(&reel_golden_name, &qa_reel_clean_img, false);
    let reel_golden_path = repo_root()
        .join("tests")
        .join("snapshots")
        .join(&reel_golden_name);
    let reel_golden_img =
        decode_png_bytes(&fs::read(&reel_golden_path).expect("read reel golden"))
            .expect("decode reel golden");
    let mp4_vs_golden =
        compare_rgba_images(&reel_golden_img, &decoded_300_rgba).expect("compare mp4 vs golden");
    assert!(
        mp4_vs_golden.psnr_db >= 32.0,
        "decoded MP4 frame ({locale}) PSNR {:.2} dB < 32.0 dB vs frozen golden",
        mp4_vs_golden.psnr_db
    );

    let decoded_650 = decode_frame_at(
        &mp4_path,
        Ticks::from_millis(QA_REEL_LATE_MS).expect("650ms"),
    )
    .expect("decode mp4 frame at 650ms");
    let decoded_650_rgba = RgbaImageBuffer::new(
        decoded_650.width,
        decoded_650.height,
        decoded_650.to_rgba8().expect("to_rgba8 650ms"),
    )
    .expect("rgba 650ms");
    assert_ne!(
        decoded_300_rgba.pixels, decoded_650_rgba.pixels,
        "timed MP4 Reel must animate video/captions over time ({locale})"
    );

    // Exact same-process same-format parity: direct zonda-render offscreen Reel frame vs MCP render_frame QA PNG!
    let offscreen_gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let mut offscreen_renderer = SceneRenderer::new();
    offscreen_renderer.ensure_device(offscreen_gpu.device_key(), offscreen_gpu.device());
    let eval_reel_frame = eval_deliverable_at(
        &post_turn_project,
        "deliv-reel",
        Ticks::from_millis(QA_REEL_TICKS_MS).expect("300ms"),
    )
    .expect("eval reel frame");
    for vlayer in eval_reel_frame.video_layers() {
        let media = &post_turn_project.media[&vlayer.media_id];
        let src_path = resolve_smart_media_path(&project_dir, media).expect("resolve smart media");
        let dec = decode_frame_at(&src_path, vlayer.source_time).expect("decode source video");
        let yuv_key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
        offscreen_renderer
            .upload_yuv420p(
                offscreen_gpu.device(),
                offscreen_gpu.queue(),
                &yuv_key,
                Yuv420pPlaneData {
                    width: dec.width,
                    height: dec.height,
                    y_plane: &dec.y_plane,
                    u_plane: &dec.u_plane,
                    v_plane: &dec.v_plane,
                    y_stride: dec.y_stride,
                    uv_stride: dec.uv_stride,
                    color_space: match dec.color_space {
                        ColorSpace::Bt709 => YuvColorSpace::Bt709,
                        ColorSpace::Bt601 => YuvColorSpace::Bt601,
                    },
                    color_range: match dec.color_range {
                        ColorRange::Limited => YuvColorRange::Limited,
                        ColorRange::Full => YuvColorRange::Full,
                    },
                },
            )
            .expect("upload yuv420p");
    }
    let direct_reel_rgba = offscreen_gpu
        .render_frame_rgba(&mut offscreen_renderer, &project_dir, &eval_reel_frame)
        .expect("render direct offscreen reel frame");
    let reel_exact_parity = compare_rgba_images(&direct_reel_rgba, &qa_reel_clean_img)
        .expect("compare direct offscreen vs render_frame");
    assert_eq!(
        reel_exact_parity.max_channel_delta, 0,
        "same-format zonda-render offscreen Reel frame must match MCP render_frame pixel-for-pixel (max_delta={})",
        reel_exact_parity.max_channel_delta
    );

    // Export static multi-page 4:5 Carousel Deliverable to PNG + PDF via zondad Export Jobs.
    let png_start = client
        .start_export(&ExportStartRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-carousel".to_string(),
            format: Some(ExportFormat::Png),
            output_name: Some(format!("campaign-carousel-{locale}")),
        })
        .await
        .expect("start carousel PNG export");
    let png_job = wait_for_export_completion(&mut ws, &project_str, &png_start.job.job_id).await;
    assert_eq!(
        png_job.progress.state,
        ExportJobState::Completed,
        "carousel PNG export ({locale}) failed: {:?}",
        png_job.progress.error
    );
    assert_eq!(png_job.output_paths.len(), 2);

    let export_p0 = decode_png_bytes(&fs::read(&png_job.output_paths[0]).expect("read export p0"))
        .expect("decode export p0");
    let export_p1 = decode_png_bytes(&fs::read(&png_job.output_paths[1]).expect("read export p1"))
        .expect("decode export p1");
    assert_eq!(
        (export_p0.width, export_p0.height),
        (CAROUSEL_EXPORT_WIDTH, CAROUSEL_EXPORT_HEIGHT)
    );
    assert_eq!(
        (export_p1.width, export_p1.height),
        (CAROUSEL_EXPORT_WIDTH, CAROUSEL_EXPORT_HEIGHT)
    );
    assert_non_blank_image(&export_p0, "carousel p0");
    assert_non_blank_image(&export_p1, "carousel p1");
    assert_ne!(export_p0.pixels, export_p1.pixels);

    // Brand Kit Studio Ember colors must be visibly rendered via bound Core Variables!
    assert!(
        count_brand_ember_accent_pixels(&export_p0) >= 80,
        "carousel slide 1 ({locale}) must render Studio Ember Brand Kit primary crimson text"
    );
    assert!(
        count_brand_ember_accent_pixels(&export_p1) >= 80,
        "carousel slide 2 ({locale}) must render Studio Ember Brand Kit warm amber text"
    );

    // Exact pixel equality between zondad headless PNG export and MCP render_frame QA PNG!
    let qa_p0 = decode_png_bytes(&fs::read(&qa_carousel_p0_path).expect("read qa p0"))
        .expect("decode qa p0");
    let qa_p1 = decode_png_bytes(&fs::read(&qa_carousel_p1_path).expect("read qa p1"))
        .expect("decode qa p1");
    assert_eq!(
        compare_rgba_images(&export_p0, &qa_p0)
            .expect("p0 exact parity")
            .max_channel_delta,
        0,
        "zondad carousel slide 1 PNG export must equal MCP render_frame pixel-for-pixel"
    );
    assert_eq!(
        compare_rgba_images(&export_p1, &qa_p1)
            .expect("p1 exact parity")
            .max_channel_delta,
        0,
        "zondad carousel slide 2 PNG export must equal MCP render_frame pixel-for-pixel"
    );

    // Also verify `zonda export --png` CLI output equals MCP render_frame QA PNG pixel-for-pixel!
    let cli_export_out = ProcessCommand::new(zonda_cli)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .args([
            "export",
            "--png",
            "--project",
            &project_str,
            "--deliverable",
            "deliv-carousel",
            "--out",
            &format!("cli-carousel-{locale}"),
        ])
        .output()
        .expect("run zonda export --png");
    assert!(
        cli_export_out.status.success(),
        "zonda export --png failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cli_export_out.stdout),
        String::from_utf8_lossy(&cli_export_out.stderr)
    );
    let cli_p0_path = project_dir
        .join(EXPORTS_DIR_NAME)
        .join(format!("cli-carousel-{locale}-page-01.png"));
    let cli_p0 =
        decode_png_bytes(&fs::read(&cli_p0_path).expect("read cli p0")).expect("decode cli p0");
    assert_eq!(
        compare_rgba_images(&cli_p0, &qa_p0)
            .expect("cli vs qa exact parity")
            .max_channel_delta,
        0,
        "zonda export --png must equal MCP render_frame QA PNG pixel-for-pixel"
    );

    // Compare exported Carousel pages against committed PNG goldens.
    verify_or_update_golden(&format!("i1_carousel_p1_{locale}_golden.png"), &export_p0, false);
    verify_or_update_golden(&format!("i1_carousel_p2_{locale}_golden.png"), &export_p1, false);

    // Export static multi-page 4:5 Carousel Deliverable to PDF via zondad Export Jobs.
    let pdf_start = client
        .start_export(&ExportStartRequest {
            project_dir: project_str.clone(),
            deliverable_id: "deliv-carousel".to_string(),
            format: Some(ExportFormat::Pdf),
            output_name: Some(format!("campaign-carousel-{locale}.pdf")),
        })
        .await
        .expect("start carousel PDF export");
    let pdf_job = wait_for_export_completion(&mut ws, &project_str, &pdf_start.job.job_id).await;
    assert_eq!(
        pdf_job.progress.state,
        ExportJobState::Completed,
        "carousel PDF export ({locale}) failed: {:?}",
        pdf_job.progress.error
    );
    assert_eq!(pdf_job.output_paths.len(), 1);
    let pdf_bytes = fs::read(&pdf_job.output_paths[0]).expect("read exported PDF");
    let pdf_info = inspect_pdf_bytes(&pdf_bytes).expect("inspect valid PDF document");
    assert_eq!(pdf_info.page_count, 2);

    // Final non-destructive Smart Media integrity check after full lifecycle through export!
    video_fp.assert_unchanged("full Campaign Pack lifecycle through export");
    image_fp.assert_unchanged("full Campaign Pack lifecycle through export");
    assert_no_symlinks_or_hardlinks_in_tree(&project_dir, "full Campaign Pack lifecycle");

    ws.close().await.expect("close WS");
    (qa_reel_clean_img, export_p0)
}

#[tokio::test]
async fn campaign_pack_end_to_end_en_and_es_security_media_whisper_acp_mcp_snapshots_and_parity_exports()
{
    let mock_acp = ensure_mock_acp_binary();
    let mock_whisper = ensure_mock_whisper_binary();
    let zonda_cli = ensure_zonda_cli_binary();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start loopback zondad");

    // 1. Verify loopback-only bind, 0600 discovery token file, and Host/Origin/auth/traversal guards.
    assert!(
        daemon.addr().ip().is_loopback(),
        "zondad must bind strictly to loopback, got {}",
        daemon.addr()
    );
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();
    assert!(token.len() >= 64, "bearer token must have >= 256-bit hex entropy");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let discovery_path = runtime_dir.join("daemon.json");
        let mode = fs::metadata(&discovery_path)
            .expect("discovery metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "daemon.json must enforce 0600 permissions, got {mode:04o}"
        );
    }

    // Missing token -> 401
    let (status, _, _) = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(status, 401);

    // Invalid token -> 401
    let (status, _, _) = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong-token\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(status, 401);

    // Foreign Origin -> 403
    let (status, _, _) = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(status, 403);

    // Spoofed Host (DNS rebinding) -> 403
    let (status, _, _) = send_raw_http(
        port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(status, 403);

    // Path traversal on /v1/projects/open -> 400
    let trav_body = r#"{"path":"../outside-secret"}"#;
    let (status, _, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{trav_body}",
            trav_body.len()
        ),
    );
    assert_eq!(status, 400, "path traversal on project open must be rejected");

    // Path traversal on /v1/mcp inspect_copy_docs -> MCP tool error
    let (mcp_status, mcp_resp) = post_mcp_json(
        port,
        &token,
        &json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "tools/call",
            "params": {
                "name": MCP_TOOL_INSPECT_COPY_DOCS,
                "arguments": {
                    "project_dir": projects_dir.to_string_lossy(),
                    "path": "docs/../../etc/passwd"
                }
            }
        }),
    );
    assert_eq!(mcp_status, 200);
    assert_eq!(mcp_resp["result"]["isError"], true);

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 2. Run the full Hero Campaign Pack lifecycle in BOTH `en` and `es`!
    let (en_reel, en_carousel) = run_campaign_pack_for_locale(
        &client,
        &config_dir,
        &projects_dir,
        tmp.path(),
        &mock_acp,
        &mock_whisper,
        &zonda_cli,
        &EN_COPY,
    )
    .await;
    let (es_reel, es_carousel) = run_campaign_pack_for_locale(
        &client,
        &config_dir,
        &projects_dir,
        tmp.path(),
        &mock_acp,
        &mock_whisper,
        &zonda_cli,
        &ES_COPY,
    )
    .await;

    // Confirm `en` and `es` visual outputs visibly reflect localized captions & typography.
    assert_ne!(
        en_reel.pixels, es_reel.pixels,
        "en and es 9:16 captioned Reels must render distinct localized captions"
    );
    assert_ne!(
        en_carousel.pixels, es_carousel.pixels,
        "en and es 4:5 Carousel slides must render distinct localized typography"
    );

    daemon.shutdown().await.expect("shutdown zondad");
}

#[test]
fn campaign_pack_architecture_firewall_zero_rune_outside_ui_and_zero_brand_kit_in_doc() {
    let root = repo_root();
    let non_ui_crates = [
        "zonda-time",
        "zonda-doc",
        "zonda-proto",
        "zonda-plugin",
        "zonda-engine",
        "zonda-render",
        "zonda-media",
        "zonda-acp",
        "zondad",
        "zonda",
    ];

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        if !dir.is_dir() {
            return;
        }
        for entry in fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    for crate_name in non_ui_crates {
        let crate_dir = root.join("crates").join(crate_name);
        let cargo_toml =
            fs::read_to_string(crate_dir.join("Cargo.toml")).expect("read crate Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "crate `{crate_name}` Cargo.toml must never depend on `rune`"
        );
        let mut rs_files = Vec::new();
        collect_rs_files(&crate_dir.join("src"), &mut rs_files);
        let forbidden_use = format!("use {}", "rune");
        let forbidden_path = format!("{}::", "rune");
        for file in rs_files {
            let content = fs::read_to_string(&file).expect("read rs file");
            assert!(
                !content.contains(&forbidden_use) && !content.contains(&forbidden_path),
                "file `{}` must never import `rune`",
                file.display()
            );
        }
    }

    // Verify zero marketing / Brand Kit / Platform Preset leakage inside `zonda-doc/src/**`.
    let mut doc_files = Vec::new();
    collect_rs_files(&root.join("crates/zonda-doc/src"), &mut doc_files);
    assert!(!doc_files.is_empty());
    for file in doc_files {
        let content = fs::read_to_string(&file).expect("read zonda-doc src file");
        for forbidden in [
            "struct BrandKit",
            "enum BrandKit",
            "struct PlatformPreset",
            "enum PlatformPreset",
            "mod brand_kit",
            "mod campaign_pack",
            "mod social_copy",
        ] {
            assert!(
                !content.contains(forbidden),
                "zonda-doc file `{}` must not contain marketing/Brand Kit symbol `{forbidden}`",
                file.display()
            );
        }
    }
}
