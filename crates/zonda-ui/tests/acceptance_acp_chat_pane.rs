use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use image::GenericImageView;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::chat::{
    ActiveSkillBadge, ChatAgentEvent, ChatAgentProfile, ChatPaneState, ChatPreviewError,
    ChatPreviewJob, ChatPreviewKey, ChatPreviewResult, ChatPreviewWorker, ChatStopReason,
    ChatThread, ChatThreadSummary, ChatToolCallRecord, ChatToolCallStatus, ChatToolCallStep,
    ChatToolCallUpdate, ChatTurn, ChatTurnStatus, RenderFramePreviewRef,
    extract_render_frame_previews, resolve_safe_preview_path,
};
use zonda_ui::daemon::{ChatPromptAck, DaemonConnection, DaemonPaths, WsEvent};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::shell::LaunchConfig;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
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
    if bin_name == "zonda-mock-acp"
        && let Ok(explicit) = std::env::var("ZONDA_MOCK_ACP_BIN")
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

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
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

fn make_colorful_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = if (x / 16 + y / 16) % 2 == 0 {
                [245, 158, 11, 255]
            } else {
                [56, 189, 248, 255]
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("colorful rgba buffer");
    encode_png_bytes(&buf).expect("encode colorful png")
}

/// Crafts a minimal valid-CRC PNG header claiming absurd dimensions (e.g., 65535x65535) so
/// pre-decode dimension bounds can be verified without allocating gigabytes.
fn craft_png_dimension_bomb(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let mut png = Vec::with_capacity(64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_chunk(&mut png, *b"IHDR", &ihdr);
    push_chunk(&mut png, *b"IEND", &[]);
    png
}

/// Creates a deterministic static Project with a colorful visual Page & Deliverable so
/// `render_frame` produces a distinct, non-blank QA PNG under `<project>/.zonda/cache/qa/`.
fn create_static_qa_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Studio QA Poster", "2026-12-16T00:00:00Z")
            .expect("init static QA project");

    let src_badge = scratch_dir.join("qa_badge.png");
    fs::write(&src_badge, make_colorful_png_bytes(96, 64)).expect("write qa badge png");
    let badge_media = import_image_copy(&canonical_dir, &src_badge, "media-qa-badge", None)
        .expect("import qa badge image");
    project.media.insert(badge_media.id.clone(), badge_media);

    let comp = Composition {
        id: "comp-poster".to_string(),
        name: "Launch Poster".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Cover Frame".to_string(),
                width: 320,
                height: 240,
                background: ColorRgba::from_u8(20, 34, 58, 255),
                layers: vec![Layer {
                    id: "layer-hero-badge".to_string(),
                    name: "Hero Badge".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 160.0,
                        y: 120.0,
                        scale_x: 2.0,
                        scale_y: 2.0,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-qa-badge".to_string(),
                    },
                }],
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);

    project.deliverables.insert(
        "deliv-poster".to_string(),
        Deliverable {
            id: "deliv-poster".to_string(),
            name: "Poster Master".to_string(),
            composition_id: "comp-poster".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save static QA project");
    (canonical_dir, project)
}

fn persist_prior_chat_thread(project_dir: &Path) {
    let chats_dir = project_dir.join(".zonda").join("chats");
    fs::create_dir_all(&chats_dir).expect("mkdir .zonda/chats");
    let prior = ChatThread {
        schema_version: 1,
        id: "thread-prior".to_string(),
        project_dir: project_dir.to_string_lossy().into_owned(),
        profile: ChatAgentProfile::Mock,
        title: Some("Prior QA Thread".to_string()),
        preferences: Default::default(),
        created_at: "2026-12-16T00:00:00Z".to_string(),
        updated_at: "2026-12-16T00:01:00Z".to_string(),
        turns: vec![ChatTurn {
            turn_id: "turn-prior-1".to_string(),
            turn_index: 1,
            prompt: "Summarize poster deliverable".to_string(),
            assistant_text: "Poster Master is a 320x240 static PNG deliverable.".to_string(),
            thought_text: None,
            steps: vec![ChatToolCallRecord {
                tool_call_id: "tc-prior-1".to_string(),
                title: "Inspect project".to_string(),
                kind: Some("read".to_string()),
                status: ChatToolCallStatus::Completed,
                raw_input: Some(json!({ "turn": 1 })),
                raw_output: Some(json!({ "ok": true })),
                text_offset: None,
            }],
            attachments: Vec::new(),
            status: ChatTurnStatus::Completed,
            stop_reason: Some(ChatStopReason::EndTurn),
            error: None,
            started_at: "2026-12-16T00:00:05Z".to_string(),
            completed_at: Some("2026-12-16T00:00:06Z".to_string()),
            snapshot_link: None,
            diff_summary: None,
        }],
    };
    let json_text = serde_json::to_string_pretty(&prior).expect("serialize prior chat thread");
    fs::write(
        chats_dir.join("thread-prior.json"),
        format!("{json_text}\n"),
    )
    .expect("write .zonda/chats/thread-prior.json");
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

fn collect_tree_keys(tree: &Value) -> Vec<String> {
    tree.get("elements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|el| el.get("key").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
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

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn assert_snapshot_region_non_blank(
    snap: &image::DynamicImage,
    logical_rect: [f64; 4],
    scale: f64,
    label: &str,
) {
    let rgba = snap.to_rgba8();
    let img_w = rgba.width();
    let img_h = rgba.height();
    let x0 = ((logical_rect[0] * scale).floor().max(0.0) as u32).min(img_w);
    let y0 = ((logical_rect[1] * scale).floor().max(0.0) as u32).min(img_h);
    let x1 = (((logical_rect[0] + logical_rect[2]) * scale)
        .ceil()
        .max(0.0) as u32)
        .min(img_w);
    let y1 = (((logical_rect[1] + logical_rect[3]) * scale)
        .ceil()
        .max(0.0) as u32)
        .min(img_h);
    assert!(
        x1 > x0.saturating_add(4) && y1 > y0.saturating_add(4),
        "{label}: expected visible non-trivial preview rect, got [{x0}..{x1}, {y0}..{y1}]"
    );

    let mut first = None;
    let mut distinct_rgb = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let px = rgba.get_pixel(x, y).0;
            match first {
                None => first = Some(px),
                Some(f) if f != px => {
                    distinct_rgb += 1;
                }
                _ => {}
            }
        }
    }
    assert!(
        distinct_rgb > 16,
        "{label}: expected colorful rendered preview pixels (distinct_rgb={distinct_rgb})"
    );
}

#[test]
fn adversarial_layer_firewall_chat_module_and_zonda_ui_isolation() {
    let root = repo_root();

    let chat_src = fs::read_to_string(root.join("crates/zonda-ui/src/chat.rs"))
        .expect("read crates/zonda-ui/src/chat.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad", "zonda_acp"] {
        assert!(
            !chat_src.contains(forbidden),
            "crates/zonda-ui/src/chat.rs must never reference `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !chat_src.contains(&forbidden),
            "crates/zonda-ui/src/chat.rs must not contain `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with('[') || trimmed.starts_with("[dependencies]")
        })
        .collect();
    for forbidden in ["zonda-engine", "zondad", "zonda-acp"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend on `{forbidden}` (ADR-0001)"
        );
    }
}

#[test]
fn launch_config_parses_chat_cli_flags_safely() {
    let args: Vec<String> = vec![
        "--chat-profile",
        "mock",
        "--chat-thread",
        "thread-qa",
        "--chat-prompt",
        "[mcp-render-frame]",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let cfg = LaunchConfig::from_extra_args(&args);
    assert_eq!(cfg.chat_profile, Some(ChatAgentProfile::Mock));
    assert_eq!(cfg.chat_thread.as_deref(), Some("thread-qa"));
    assert_eq!(cfg.chat_prompt.as_deref(), Some("[mcp-render-frame]"));

    let bad_args = vec!["--chat-profile".to_string(), "not-an-agent".to_string()];
    let bad_cfg = LaunchConfig::from_extra_args(&bad_args);
    assert_eq!(bad_cfg.chat_profile, None);

    assert_eq!(ChatAgentProfile::ALL.len(), 5);
    for profile in ChatAgentProfile::ALL {
        assert_eq!(
            ChatAgentProfile::from_cli_arg(profile.as_str()),
            Some(profile)
        );
        assert!(!profile.label_key().is_empty());
    }
}

#[test]
fn fluent_acp_chat_pane_keys_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled catalogs");

    // Agent profile label keys must resolve non-empty in both en and es without bidi isolates.
    for profile in ChatAgentProfile::ALL {
        let key = profile.label_key();
        let en_val = catalog.lookup(key);
        assert!(
            !en_val.is_empty() && en_val != key,
            "missing en key `{key}`"
        );
        assert!(!en_val.contains('\u{2068}') && !en_val.contains('\u{2069}'));
    }

    let translatable_keys = [
        "chat-agent-label",
        "chat-agent-mock",
        "chat-skills-label",
        "chat-threads-heading",
        "chat-new-thread",
        "chat-thread-untitled",
        "chat-empty-thread",
        "chat-turn-you-label",
        "chat-turn-assistant-label",
        "chat-turn-status-running",
        "chat-turn-status-completed",
        "chat-turn-status-cancelled",
        "chat-turn-status-failed",
        "chat-step-status-pending",
        "chat-step-status-in-progress",
        "chat-step-status-completed",
        "chat-step-status-failed",
        "chat-step-status-cancelled",
        "chat-step-expand",
        "chat-step-collapse",
        "chat-step-input-label",
        "chat-step-output-label",
        "chat-preview-heading",
        "chat-preview-loading",
        "chat-preview-unavailable",
        "chat-send",
        "chat-cancel",
    ];

    let mut en_vals = Vec::new();
    for key in translatable_keys {
        let val = catalog.lookup(key);
        assert!(!val.is_empty() && val != key, "missing en key `{key}`");
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_vals.push((key, val));
    }

    let mut agent_args = FluentArgs::new();
    agent_args.set("agent", "Mock ACP");
    let en_agent_badge = catalog.lookup_args("chat-active-agent-badge", &agent_args);
    assert!(
        en_agent_badge.contains("Mock ACP") && en_agent_badge != "chat-active-agent-badge",
        "expected formatted en chat-active-agent-badge, got `{en_agent_badge}`"
    );

    let mut step_args_1 = FluentArgs::new();
    step_args_1.set("count", 1);
    let en_step_1 = catalog.lookup_args("chat-step-count", &step_args_1);
    assert!(
        en_step_1.contains('1') && en_step_1 != "chat-step-count",
        "expected formatted en chat-step-count(1), got `{en_step_1}`"
    );
    let mut step_args_2 = FluentArgs::new();
    step_args_2.set("count", 2);
    let en_step_2 = catalog.lookup_args("chat-step-count", &step_args_2);
    assert!(en_step_2.contains('2') && en_step_2 != en_step_1);

    catalog.set_locale("es").expect("switch to es");
    for profile in ChatAgentProfile::ALL {
        let key = profile.label_key();
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing es key `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
    }

    for (key, en_val) in en_vals {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing es key `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, es_val,
            "key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }

    let es_agent_badge = catalog.lookup_args("chat-active-agent-badge", &agent_args);
    assert!(
        es_agent_badge.contains("Mock ACP") && es_agent_badge != en_agent_badge,
        "chat-active-agent-badge must localize between en and es"
    );
    let es_step_2 = catalog.lookup_args("chat-step-count", &step_args_2);
    assert!(es_step_2.contains('2') && es_step_2 != en_step_2);

    // Generic BCP-47 regional fallback (no hardcoded 2-language enum)
    assert_eq!(catalog.set_locale("es-AR").expect("set es-AR"), "es");
    assert_eq!(catalog.set_locale("ja-JP").expect("set ja-JP"), "en");
}

#[test]
fn chat_pane_state_streaming_reducer_dedup_step_toggles_and_payload_formatting() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("ReducerStudio");
    fs::create_dir_all(&project_dir).expect("mkdir project");

    let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
    assert_eq!(state.active_profile(), ChatAgentProfile::Mock);
    assert!(!state.is_turn_running());
    assert!(state.active_thread().is_none());

    state.set_threads(vec![ChatThreadSummary {
        id: "thread-1".to_string(),
        profile: ChatAgentProfile::Mock,
        title: Some("QA Thread".to_string()),
        turn_count: 0,
        created_at: "2026-12-16T00:00:00Z".to_string(),
        updated_at: "2026-12-16T00:00:00Z".to_string(),
    }]);
    assert_eq!(state.threads().len(), 1);

    state.set_active_skills(vec![ActiveSkillBadge {
        id: "visual-brand-qa".to_string(),
        name: "Visual Brand QA".to_string(),
        source: "builtin".to_string(),
    }]);
    assert_eq!(state.active_skills().len(), 1);
    assert_eq!(state.active_skills()[0].id, "visual-brand-qa");

    state.select_loaded_thread(ChatThread {
        schema_version: 1,
        id: "thread-1".to_string(),
        project_dir: project_dir.to_string_lossy().into_owned(),
        profile: ChatAgentProfile::Mock,
        title: Some("QA Thread".to_string()),
        preferences: Default::default(),
        created_at: "2026-12-16T00:00:00Z".to_string(),
        updated_at: "2026-12-16T00:00:00Z".to_string(),
        turns: Vec::new(),
    });
    assert_eq!(state.active_thread().expect("active thread").id, "thread-1");

    // Begin optimistic turn 1
    state.begin_optimistic_turn(
        "thread-1",
        "turn-1",
        1,
        "[mcp-render-frame]".to_string(),
        "2026-12-16T00:00:10Z".to_string(),
    );
    assert!(state.is_turn_running());

    // Stream tool_call (seq 1)
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        1,
        ChatAgentEvent::ToolCall(ChatToolCallStep {
            tool_call_id: "tc-1-render-frame".to_string(),
            title: "Visual QA render_frame via MCP".to_string(),
            kind: Some("read".to_string()),
            status: ChatToolCallStatus::InProgress,
            raw_input: Some(json!({ "deliverable_id": "deliv-poster" })),
        }),
    ));
    // Duplicate and out-of-order sequences must be ignored idempotently.
    assert!(!state.apply_agent_event(
        "thread-1",
        "turn-1",
        1,
        ChatAgentEvent::MessageChunk {
            text: "DUPLICATE".to_string(),
        },
    ));
    assert!(!state.apply_agent_event(
        "thread-1",
        "turn-1",
        0,
        ChatAgentEvent::MessageChunk {
            text: "STALE".to_string(),
        },
    ));
    // Unrelated thread events must be ignored.
    assert!(!state.apply_agent_event(
        "thread-other",
        "turn-1",
        2,
        ChatAgentEvent::MessageChunk {
            text: "WRONG THREAD".to_string(),
        },
    ));

    // Thought chunk (seq 2)
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        2,
        ChatAgentEvent::ThoughtChunk {
            text: "Checking cover slide contrast.".to_string(),
        },
    ));

    // Tool call update with render_frame output (seq 3)
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        3,
        ChatAgentEvent::ToolCallUpdate(ChatToolCallUpdate {
            tool_call_id: "tc-1-render-frame".to_string(),
            title: None,
            status: Some(ChatToolCallStatus::Completed),
            raw_output: Some(json!({
                "renders": [{
                    "deliverable_id": "deliv-poster",
                    "composition_id": "comp-poster",
                    "relative_path": ".zonda/cache/qa/deliv-poster_page0.png",
                    "width": 320,
                    "height": 240,
                    "mime_type": "image/png",
                    "sha256": "abc123"
                }]
            })),
        }),
    ));

    // Ordered assistant message chunks (seq 4 & 5)
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        4,
        ChatAgentEvent::MessageChunk {
            text: "Rendered ".to_string(),
        },
    ));
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        5,
        ChatAgentEvent::MessageChunk {
            text: "1 visual QA frame.".to_string(),
        },
    ));

    // Turn completed (seq 6)
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-1",
        6,
        ChatAgentEvent::TurnCompleted {
            stop_reason: ChatStopReason::EndTurn,
        },
    ));
    assert!(!state.is_turn_running());

    let thread = state.active_thread().expect("thread-1");
    assert_eq!(thread.turns.len(), 1);
    let t1 = &thread.turns[0];
    assert_eq!(t1.assistant_text, "Rendered 1 visual QA frame.");
    assert_eq!(
        t1.thought_text.as_deref(),
        Some("Checking cover slide contrast.")
    );
    assert_eq!(t1.status, ChatTurnStatus::Completed);
    assert_eq!(t1.stop_reason, Some(ChatStopReason::EndTurn));
    assert_eq!(t1.steps.len(), 1);
    assert_eq!(t1.steps[0].status, ChatToolCallStatus::Completed);

    // Collapsible step cards default to collapsed and toggle cleanly.
    assert!(!state.is_step_expanded("tc-1-render-frame"));
    assert!(state.toggle_step_expanded("tc-1-render-frame"));
    assert!(state.is_step_expanded("tc-1-render-frame"));
    assert!(!state.toggle_step_expanded("tc-1-render-frame"));
    assert!(!state.is_step_expanded("tc-1-render-frame"));

    // Preview jobs collected from completed render_frame outputs.
    let jobs = state.collect_preview_jobs(&project_dir);
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].preview.relative_path.as_deref(),
        Some(".zonda/cache/qa/deliv-poster_page0.png")
    );

    // Turn 2: TurnFailed transition
    state.begin_optimistic_turn(
        "thread-1",
        "turn-2",
        2,
        "fail turn".to_string(),
        "2026-12-16T00:01:00Z".to_string(),
    );
    assert!(state.is_turn_running());
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-2",
        1,
        ChatAgentEvent::TurnFailed {
            error: "agent exited unexpectedly".to_string(),
        },
    ));
    assert!(!state.is_turn_running());
    let t2 = &state.active_thread().expect("thread-1").turns[1];
    assert_eq!(t2.status, ChatTurnStatus::Failed);
    assert_eq!(t2.error.as_deref(), Some("agent exited unexpectedly"));

    // Turn 3: Cancelled stop reason transition
    state.begin_optimistic_turn(
        "thread-1",
        "turn-3",
        3,
        "[slow] cancel".to_string(),
        "2026-12-16T00:02:00Z".to_string(),
    );
    assert!(state.apply_agent_event(
        "thread-1",
        "turn-3",
        1,
        ChatAgentEvent::TurnCompleted {
            stop_reason: ChatStopReason::Cancelled,
        },
    ));
    assert!(!state.is_turn_running());
    let t3 = &state.active_thread().expect("thread-1").turns[2];
    assert_eq!(t3.status, ChatTurnStatus::Cancelled);
    assert_eq!(t3.stop_reason, Some(ChatStopReason::Cancelled));

    // Bounded pretty-print formatting for huge tool payloads.
    let huge = json!({ "blob": "A".repeat(128 * 1024) });
    let formatted = ChatPaneState::format_step_payload(&huge);
    assert!(!formatted.is_empty());
    assert!(
        formatted.len() <= 8192,
        "format_step_payload must bound huge JSON payloads (got {} bytes)",
        formatted.len()
    );
}

#[test]
fn extract_render_frame_previews_and_adversarial_safe_path_and_worker_bounds() {
    // 1. Extraction across supported shapes + non-PNG filtering + count clamping
    let multi_shape = json!({
        "renders": [
            {
                "deliverable_id": "deliv-poster",
                "composition_id": "comp-poster",
                "relative_path": ".zonda/cache/qa/frame0.png",
                "width": 320,
                "height": 240,
                "mime_type": "image/png",
                "sha256": "deadbeef"
            },
            {
                "relative_path": ".zonda/cache/qa/ignored.txt",
                "mime_type": "text/plain"
            }
        ]
    });
    let extracted_multi = extract_render_frame_previews(&multi_shape);
    assert_eq!(extracted_multi.len(), 1);
    assert_eq!(
        extracted_multi[0].relative_path.as_deref(),
        Some(".zonda/cache/qa/frame0.png")
    );
    assert_eq!(extracted_multi[0].width, Some(320));
    assert_eq!(extracted_multi[0].height, Some(240));

    let single_shape = json!({
        "deliverable_id": "deliv-poster",
        "relative_path": ".zonda/cache/qa/single.png",
        "mime_type": "image/png"
    });
    let extracted_single = extract_render_frame_previews(&single_shape);
    assert_eq!(extracted_single.len(), 1);
    assert_eq!(
        extracted_single[0].relative_path.as_deref(),
        Some(".zonda/cache/qa/single.png")
    );

    let flood_renders: Vec<Value> = (0..128)
        .map(|i| {
            json!({
                "relative_path": format!(".zonda/cache/qa/frame_{i}.png"),
                "mime_type": "image/png"
            })
        })
        .collect();
    let clamped = extract_render_frame_previews(&json!({ "renders": flood_renders }));
    assert!(
        !clamped.is_empty() && clamped.len() <= 16,
        "extract_render_frame_previews must clamp excessive preview counts, got {}",
        clamped.len()
    );

    // 2. Adversarial path-containment verification for resolve_safe_preview_path
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("SafePreviewProj");
    let qa_dir = project_dir.join(".zonda").join("cache").join("qa");
    let assets_dir = project_dir.join("assets");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(&qa_dir).expect("mkdir qa");
    fs::create_dir_all(&assets_dir).expect("mkdir assets");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");

    let valid_png_bytes = make_colorful_png_bytes(48, 32);
    let valid_png = qa_dir.join("valid.png");
    fs::write(&valid_png, &valid_png_bytes).expect("write valid png");
    let non_png = qa_dir.join("notes.txt");
    fs::write(&non_png, b"not a png").expect("write notes.txt");
    let asset_png = assets_dir.join("logo.png");
    fs::write(&asset_png, &valid_png_bytes).expect("write asset png");
    let outside_png = outside_dir.join("secret.png");
    fs::write(&outside_png, &valid_png_bytes).expect("write outside png");
    let fake_dir_png = qa_dir.join("dir_as_file.png");
    fs::create_dir_all(&fake_dir_png).expect("mkdir fake dir png");

    // Valid preview strictly under .zonda/cache/ succeeds.
    let ok_ref = RenderFramePreviewRef {
        relative_path: Some(".zonda/cache/qa/valid.png".to_string()),
        output_path: None,
        deliverable_id: Some("deliv-poster".to_string()),
        composition_id: Some("comp-poster".to_string()),
        width: Some(48),
        height: Some(32),
        mime_type: Some("image/png".to_string()),
        sha256: Some("valid-sha".to_string()),
    };
    let resolved_ok: Result<PathBuf, ChatPreviewError> =
        resolve_safe_preview_path(&project_dir, &ok_ref);
    assert_eq!(
        resolved_ok.expect("valid cache preview must resolve"),
        fs::canonicalize(&valid_png).expect("canonical valid png")
    );

    // Reject ../ path traversal in relative_path
    let traversal_rel = RenderFramePreviewRef {
        relative_path: Some(".zonda/cache/../../outside/secret.png".to_string()),
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &traversal_rel).is_err(),
        "must reject ../ traversal in relative_path"
    );

    // Reject ../ path traversal in output_path
    let traversal_abs = RenderFramePreviewRef {
        relative_path: None,
        output_path: Some(
            project_dir
                .join(".zonda")
                .join("cache")
                .join("..")
                .join("..")
                .join("assets")
                .join("logo.png")
                .to_string_lossy()
                .into_owned(),
        ),
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &traversal_abs).is_err(),
        "must reject ../ traversal in output_path"
    );

    // Reject path inside assets/ (outside .zonda/cache/)
    let outside_cache_asset = RenderFramePreviewRef {
        relative_path: Some("assets/logo.png".to_string()),
        output_path: Some(asset_png.to_string_lossy().into_owned()),
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &outside_cache_asset).is_err(),
        "must reject files outside .zonda/cache/ (including assets/)"
    );

    // Reject absolute path completely outside project
    let outside_proj = RenderFramePreviewRef {
        relative_path: None,
        output_path: Some(outside_png.to_string_lossy().into_owned()),
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &outside_proj).is_err(),
        "must reject absolute paths outside .zonda/cache/"
    );

    // Reject non-.png file inside .zonda/cache/
    let wrong_ext = RenderFramePreviewRef {
        relative_path: Some(".zonda/cache/qa/notes.txt".to_string()),
        output_path: None,
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &wrong_ext).is_err(),
        "must reject non-.png files"
    );

    // Reject directory named *.png
    let dir_named_png = RenderFramePreviewRef {
        relative_path: Some(".zonda/cache/qa/dir_as_file.png".to_string()),
        output_path: None,
        ..ok_ref.clone()
    };
    assert!(
        resolve_safe_preview_path(&project_dir, &dir_named_png).is_err(),
        "must reject directories masquerading as .png files"
    );

    // Reject symlink inside .zonda/cache/ pointing outside .zonda/cache/
    #[cfg(unix)]
    {
        let escape_link = qa_dir.join("escape_symlink.png");
        std::os::unix::fs::symlink(&outside_png, &escape_link).expect("create escape symlink");
        let symlink_ref = RenderFramePreviewRef {
            relative_path: Some(".zonda/cache/qa/escape_symlink.png".to_string()),
            output_path: None,
            ..ok_ref.clone()
        };
        assert!(
            resolve_safe_preview_path(&project_dir, &symlink_ref).is_err(),
            "must reject symlinks escaping .zonda/cache/"
        );
    }

    // 3. Background ChatPreviewWorker: non-blocking decode + corrupt & PNG-bomb pre-decode bounds
    let corrupt_png = qa_dir.join("corrupt.png");
    fs::write(&corrupt_png, b"\x89PNG\r\n\x1a\nCORRUPT_GARBAGE").expect("write corrupt png");
    let bomb_png = qa_dir.join("bomb.png");
    fs::write(&bomb_png, craft_png_dimension_bomb(65535, 65535)).expect("write png bomb");

    let wakeup_hits = Arc::new(AtomicUsize::new(0));
    let wakeup_hits_clone = Arc::clone(&wakeup_hits);
    let worker = ChatPreviewWorker::start(Box::new(move || {
        wakeup_hits_clone.fetch_add(1, Ordering::SeqCst);
    }));

    let key_valid = ChatPreviewKey {
        project_dir: project_dir.clone(),
        path_key: ".zonda/cache/qa/valid.png".to_string(),
        sha256: Some("valid-sha".to_string()),
    };
    let key_corrupt = ChatPreviewKey {
        project_dir: project_dir.clone(),
        path_key: ".zonda/cache/qa/corrupt.png".to_string(),
        sha256: None,
    };
    let key_bomb = ChatPreviewKey {
        project_dir: project_dir.clone(),
        path_key: ".zonda/cache/qa/bomb.png".to_string(),
        sha256: None,
    };
    let key_escape = ChatPreviewKey {
        project_dir: project_dir.clone(),
        path_key: ".zonda/cache/../../outside/secret.png".to_string(),
        sha256: None,
    };

    worker.submit_jobs(vec![
        ChatPreviewJob {
            key: key_valid.clone(),
            preview: ok_ref.clone(),
        },
        ChatPreviewJob {
            key: key_corrupt.clone(),
            preview: RenderFramePreviewRef {
                relative_path: Some(".zonda/cache/qa/corrupt.png".to_string()),
                output_path: None,
                ..ok_ref.clone()
            },
        },
        ChatPreviewJob {
            key: key_bomb.clone(),
            preview: RenderFramePreviewRef {
                relative_path: Some(".zonda/cache/qa/bomb.png".to_string()),
                output_path: None,
                ..ok_ref.clone()
            },
        },
        ChatPreviewJob {
            key: key_escape.clone(),
            preview: traversal_rel,
        },
    ]);

    assert!(
        worker.wait_until_idle(Duration::from_secs(5)),
        "ChatPreviewWorker must finish bounded jobs promptly"
    );
    let results: Vec<ChatPreviewResult> = worker.drain_results();
    assert_eq!(results.len(), 4);
    assert!(
        wakeup_hits.load(Ordering::SeqCst) >= 4,
        "ChatPreviewWorker must notify UI wakeup callback off-thread"
    );

    let res_valid = results
        .iter()
        .find(|r| r.key == key_valid)
        .expect("valid preview result");
    assert!(!res_valid.failed);
    assert_eq!((res_valid.width, res_valid.height), (48, 32));
    assert_eq!(res_valid.rgba.len(), 48 * 32 * 4);

    for (label, bad_key) in [
        ("corrupt PNG", &key_corrupt),
        ("PNG dimension bomb", &key_bomb),
        ("traversal escape", &key_escape),
    ] {
        let bad_res = results
            .iter()
            .find(|r| &r.key == bad_key)
            .unwrap_or_else(|| panic!("expected result for {label}"));
        assert!(
            bad_res.failed,
            "ChatPreviewWorker must reject {label} cleanly without panicking"
        );
    }

    let stats = worker.stats();
    assert_eq!(stats.submitted_jobs, 4);
    assert_eq!(stats.completed_jobs, 4);
    assert_eq!(stats.failed_jobs, 3);
}

#[tokio::test]
async fn daemon_connection_chats_and_active_skills_roundtrip_e2e() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let _mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("ChatApiProject");

    let mut paths = DaemonPaths::resolve(
        Some(runtime_dir.clone()),
        Some(config_dir.clone()),
        Some(projects_dir.clone()),
    )
    .expect("resolve daemon paths");
    paths.daemon_bin_override = Some(zondad_bin);

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect or spawn zondad");

    let created = conn
        .new_project(
            "Chat API Studio",
            Some(&project_dir),
            Some(&config_dir),
            None,
        )
        .await
        .expect("create project via zondad");
    let canonical_proj = PathBuf::from(&created.project_dir);

    // 1. Active Skills localized via zondad GET /v1/skills
    let en_skills = conn
        .list_active_skills(Some(&canonical_proj), Some(&config_dir), Some("en"))
        .await
        .expect("list en active skills");
    let es_skills = conn
        .list_active_skills(Some(&canonical_proj), Some(&config_dir), Some("es"))
        .await
        .expect("list es active skills");
    let en_qa = en_skills
        .iter()
        .find(|s| s.id == "visual-brand-qa")
        .expect("en visual-brand-qa skill");
    let es_qa = es_skills
        .iter()
        .find(|s| s.id == "visual-brand-qa")
        .expect("es visual-brand-qa skill");
    assert_ne!(
        en_qa.name, es_qa.name,
        "Starter Skill names must localize via zondad locale param"
    );

    // 2. Start & list & get chat thread
    let started = conn
        .start_chat(
            &canonical_proj,
            ChatAgentProfile::Mock,
            Some("thread-api"),
            Some("API Chat"),
        )
        .await
        .expect("start chat");
    assert_eq!(started.id, "thread-api");
    assert_eq!(started.profile, ChatAgentProfile::Mock);

    let listed = conn.list_chats(&canonical_proj).await.expect("list chats");
    assert!(listed.iter().any(|t| t.id == "thread-api"));

    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws");
    let hello = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws hello timeout")
        .expect("ws hello frame")
        .expect("ws hello parse");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    // 3. Send prompt & stream WS AgentEvents directly into ChatPaneState
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(started);
    let ack: ChatPromptAck = conn
        .send_chat_prompt(&canonical_proj, "thread-api", "Check layout spacing", None)
        .await
        .expect("send chat prompt");
    assert_eq!(ack.thread_id, "thread-api");
    pane.begin_optimistic_turn(
        &ack.thread_id,
        &ack.turn_id,
        ack.turn_index,
        "Check layout spacing".to_string(),
        "2026-12-16T00:00:00Z".to_string(),
    );

    while pane.is_turn_running() {
        let ev = tokio::time::timeout(Duration::from_secs(10), ws.next_event())
            .await
            .expect("ws agent event timeout")
            .expect("ws frame")
            .expect("ws decode");
        if let WsEvent::AgentEvent {
            thread_id,
            turn_id,
            sequence,
            event,
            ..
        } = ev
        {
            let typed: ChatAgentEvent =
                serde_json::from_value(event).expect("decode ChatAgentEvent from WS JSON");
            pane.apply_agent_event(&thread_id, &turn_id, sequence, typed);
        }
    }

    let persisted = conn
        .get_chat(&canonical_proj, "thread-api")
        .await
        .expect("get persisted chat");
    assert_eq!(persisted.turns.len(), 1);
    assert_eq!(persisted.turns[0].status, ChatTurnStatus::Completed);
    assert_eq!(
        pane.active_thread().expect("active thread").turns[0].assistant_text,
        persisted.turns[0].assistant_text
    );

    // 4. Cancel in-flight [slow] turn via DaemonConnection::cancel_chat_turn
    let slow_ack = conn
        .send_chat_prompt(&canonical_proj, "thread-api", "[slow] cancel test", None)
        .await
        .expect("send slow chat prompt");
    pane.begin_optimistic_turn(
        &slow_ack.thread_id,
        &slow_ack.turn_id,
        slow_ack.turn_index,
        "[slow] cancel test".to_string(),
        "2026-12-16T00:01:00Z".to_string(),
    );

    // Wait for first streaming event so turn is definitely in flight before cancel.
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(10), ws.next_event())
            .await
            .expect("slow start timeout")
            .expect("ws frame")
            .expect("ws decode");
        if let WsEvent::AgentEvent {
            thread_id,
            turn_id,
            sequence,
            event,
            ..
        } = ev
            && turn_id == slow_ack.turn_id
        {
            let typed: ChatAgentEvent =
                serde_json::from_value(event).expect("decode slow ChatAgentEvent");
            pane.apply_agent_event(&thread_id, &turn_id, sequence, typed);
            break;
        }
    }

    let cancelled = conn
        .cancel_chat_turn(&canonical_proj, "thread-api")
        .await
        .expect("cancel slow turn");
    assert!(cancelled, "cancelling an in-flight turn must return true");

    while pane.is_turn_running() {
        let ev = tokio::time::timeout(Duration::from_secs(10), ws.next_event())
            .await
            .expect("ws cancel completion timeout")
            .expect("ws frame")
            .expect("ws decode");
        if let WsEvent::AgentEvent {
            thread_id,
            turn_id,
            sequence,
            event,
            ..
        } = ev
        {
            let typed: ChatAgentEvent =
                serde_json::from_value(event).expect("decode cancel ChatAgentEvent");
            pane.apply_agent_event(&thread_id, &turn_id, sequence, typed);
        }
    }

    let after_cancel = conn
        .get_chat(&canonical_proj, "thread-api")
        .await
        .expect("get chat after cancel");
    assert_eq!(after_cancel.turns.len(), 2);
    assert_eq!(after_cancel.turns[1].status, ChatTurnStatus::Cancelled);

    let _ = ws.close().await;
    let _ = conn.shutdown().await;
}

#[test]
fn headless_rune_acp_chat_pane_render_frame_cancel_and_en_es_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("StudioQA");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = create_static_qa_project(&project_dir, &scratch_dir);
    persist_prior_chat_thread(&canonical_proj);

    let read_tree = |p: &Path| -> Value {
        let v: Value = serde_json::from_str(
            &fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())),
        )
        .expect("parse tree json");
        assert_eq!(
            v["warnings"],
            Value::Array(vec![]),
            "tree {} must have zero warnings, got: {}",
            p.display(),
            v["warnings"]
        );
        v
    };

    // --- Run 1 (EN, Chat-First): Submit [mcp-render-frame], wait for live WS + PNG preview, expand step card ---
    let run1_script = tmp.path().join("u5a_run1_en.json");
    fs::write(
        &run1_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.10, "type": "move", "key": "chat-preview-image-tc-1-render-frame-0", "wait_s": 15.0},
            {"t": 0.16, "type": "tap", "key": "chat-step-toggle-tc-1-render-frame", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.20, "type": "move", "key": "chat-step-details-tc-1-render-frame", "wait_s": 5.0}
        ]"#,
    )
    .expect("write run1 script");

    let en_snap = tmp.path().join("u5a_chat_render_frame_en.png");
    let en_tree_path = tmp.path().join("u5a_chat_render_frame_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            run1_script.to_str().expect("run1 script"),
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
            "--tree-at",
            "0.12",
            "--fps",
            "120",
            "--at",
            "0.24",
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
            canonical_proj.to_str().expect("project"),
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-qa",
            "--chat-prompt",
            "[mcp-render-frame]",
        ])
        .output()
        .expect("run zonda-ui u5a en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui U5a EN run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_before_expand = read_tree(&tmp.path().join("u5a_chat_render_frame_en.0.json"));
    let en_tree = read_tree(&en_tree_path);

    // Step details must start collapsed before clicking the toggle!
    assert!(
        find_element(&en_before_expand, "chat-step-details-tc-1-render-frame").is_none(),
        "tool-call step details must be collapsed by default before tapping toggle"
    );
    assert!(
        find_element(&en_before_expand, "chat-preview-image-tc-1-render-frame-0").is_some(),
        "inline render_frame preview must render once decoded off-thread"
    );

    let en_keys = collect_tree_keys(&en_tree);
    for required_key in [
        "chat-context-bar",
        "chat-active-agent-badge",
        "chat-active-skills-strip",
        "chat-skill-badge-visual-brand-qa",
        "chat-skill-badge-hook-writer",
        "chat-skill-badge-repurposer",
        "chat-skill-badge-ad-variant-matrix",
        "chat-thread-bar",
        "chat-thread-item-thread-prior",
        "chat-thread-item-thread-qa",
        "chat-new-thread-btn",
        "chat-thread-messages",
        "chat-turn-0",
        "chat-turn-prompt-0",
        "chat-turn-reply-0",
        "chat-turn-status-completed-0",
        "chat-step-card-tc-1-discover",
        "chat-step-card-tc-1-render-frame",
        "chat-step-toggle-tc-1-render-frame",
        "chat-step-details-tc-1-render-frame",
        "chat-preview-card-tc-1-render-frame-0",
        "chat-preview-image-tc-1-render-frame-0",
        "chat-composer-input",
        "chat-send-btn",
    ] {
        assert!(
            find_element(&en_tree, required_key).is_some(),
            "expected key `{required_key}` in U5a EN tree; available keys: {en_keys:?}"
        );
    }

    // Verify inline render_frame PNG visibly rendered in the EN snapshot
    let en_img = image::open(&en_snap).expect("open en snap");
    let preview_rect = element_rect(&en_tree, "chat-preview-image-tc-1-render-frame-0");
    assert!(
        preview_rect[2] > 20.0 && preview_rect[3] > 20.0,
        "inline render_frame preview must have non-trivial dimensions: {preview_rect:?}"
    );
    assert_snapshot_region_non_blank(&en_img, preview_rect, 2.0, "EN inline render_frame preview");

    // Verify QA PNG cache and persisted chat thread exist on disk
    let qa_dir = canonical_proj.join(".zonda").join("cache").join("qa");
    assert!(
        fs::read_dir(&qa_dir).expect("read .zonda/cache/qa").count() >= 1,
        "expected render_frame PNG output under .zonda/cache/qa/"
    );
    assert!(
        canonical_proj
            .join(".zonda")
            .join("chats")
            .join("thread-qa.json")
            .is_file(),
        "expected persisted .zonda/chats/thread-qa.json"
    );

    // --- Run 2 (Cancellation E2E): Submit [slow] prompt, click cancel, verify cancelled status & disk persistence ---
    let cancel_script = tmp.path().join("u5a_run2_cancel.json");
    fs::write(
        &cancel_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.08, "type": "tap", "key": "chat-cancel-btn", "hold": 0.02, "wait_s": 10.0},
            {"t": 0.14, "type": "move", "key": "chat-turn-status-cancelled-0", "wait_s": 10.0}
        ]"#,
    )
    .expect("write cancel script");

    let cancel_tree_path = tmp.path().join("u5a_cancel.json");
    let cancel_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            cancel_script.to_str().expect("cancel script"),
            "--tree",
            cancel_tree_path.to_str().expect("cancel tree"),
            "--fps",
            "120",
            "--at",
            "0.20",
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
            canonical_proj.to_str().expect("project"),
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-cancel",
            "--chat-prompt",
            "[slow] test cancel",
        ])
        .output()
        .expect("run zonda-ui u5a cancel");
    let cancel_stderr = String::from_utf8_lossy(&cancel_out.stderr);
    assert!(
        cancel_out.status.success(),
        "zonda-ui U5a cancel run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cancel_out.stdout),
        cancel_stderr
    );

    let cancel_tree = read_tree(&cancel_tree_path);
    assert!(
        find_element(&cancel_tree, "chat-turn-status-cancelled-0").is_some(),
        "expected cancelled turn status badge in tree"
    );
    assert!(
        find_element(&cancel_tree, "chat-cancel-btn").is_none()
            && find_element(&cancel_tree, "chat-send-btn").is_some(),
        "after cancellation finishes, cancel button must switch back to send button"
    );

    let persisted_cancel_path = canonical_proj
        .join(".zonda")
        .join("chats")
        .join("thread-cancel.json");
    let persisted_cancel: ChatThread = serde_json::from_str(
        &fs::read_to_string(&persisted_cancel_path).expect("read thread-cancel.json"),
    )
    .expect("parse thread-cancel.json");
    assert_eq!(persisted_cancel.turns.len(), 1);
    assert_eq!(persisted_cancel.turns[0].status, ChatTurnStatus::Cancelled);

    // --- Run 3 (ES, persisted thread reload + Spanish localization + inline preview) ---
    let es_script = tmp.path().join("u5a_run3_es.json");
    fs::write(
        &es_script,
        r#"[
            {"t": 0.04, "type": "move", "key": "chat-preview-image-tc-1-render-frame-0", "wait_s": 15.0}
        ]"#,
    )
    .expect("write es script");

    let es_snap = tmp.path().join("u5a_chat_render_frame_es.png");
    let es_tree_path = tmp.path().join("u5a_chat_render_frame_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            es_script.to_str().expect("es script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.14",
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
            canonical_proj.to_str().expect("project"),
            "--layout",
            "chat-first",
            "--locale",
            "es",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-qa",
        ])
        .output()
        .expect("run zonda-ui u5a es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui U5a ES run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_tree(&es_tree_path);
    for required_key in [
        "chat-context-bar",
        "chat-active-agent-badge",
        "chat-active-skills-strip",
        "chat-skill-badge-visual-brand-qa",
        "chat-thread-bar",
        "chat-thread-item-thread-prior",
        "chat-thread-item-thread-qa",
        "chat-turn-0",
        "chat-turn-reply-0",
        "chat-turn-status-completed-0",
        "chat-step-card-tc-1-render-frame",
        "chat-preview-image-tc-1-render-frame-0",
    ] {
        assert!(
            find_element(&es_tree, required_key).is_some(),
            "expected persisted reload key `{required_key}` in U5a ES tree"
        );
    }

    let mut es_catalog = I18nCatalog::bundled().expect("bundled catalog");
    es_catalog.set_locale("es").expect("set es");
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    for expected in [
        es_catalog.lookup("chat-send"),
        es_catalog.lookup("chat-new-thread"),
        es_catalog.lookup("chat-turn-status-completed"),
        es_catalog.lookup("chat-agent-mock"),
        "Control de Calidad Visual de Marca".to_string(),
    ] {
        assert!(
            es_texts.iter().any(|s| s.contains(&expected)),
            "U5a ES tree must localize `{expected}`, got: {es_texts:?}"
        );
    }

    let es_img = image::open(&es_snap).expect("open es snap");
    let es_preview_rect = element_rect(&es_tree, "chat-preview-image-tc-1-render-frame-0");
    assert_snapshot_region_non_blank(
        &es_img,
        es_preview_rect,
        2.0,
        "ES reloaded inline render_frame preview",
    );

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) both U5a snapshot goldens ---
    let golden_checks = [
        ("u5a_chat_render_frame_en_golden.png", &en_snap, &en_img),
        ("u5a_chat_render_frame_es_golden.png", &es_snap, &es_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U5a snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("U5a EN render_frame", &en_stderr),
            ("U5a Cancel flow", &cancel_stderr),
            ("U5a ES persisted reload", &es_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
