use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::layout::{
    ChatPaneTab, DEFAULT_WINDOW_WIDTH, MAX_LEFT_WIDTH, MAX_RIGHT_WIDTH, MIN_CENTER_WIDTH,
    MIN_LEFT_WIDTH, MIN_RIGHT_WIDTH, PaneSlot, ResourceSection, SPLITTER_WIDTH, SplitterHandle,
    WorkspaceLayout, WorkspaceMode,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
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

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key).unwrap_or_else(|| {
        panic!("expected element with key `{key}` in tree JSON");
    });
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4, "rect for `{key}` must have 4 components");
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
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

#[test]
fn default_workspace_mode_is_chat_first_with_expected_pane_order() {
    assert_eq!(WorkspaceMode::default(), WorkspaceMode::ChatFirst);

    let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
    assert_eq!(layout.mode(), WorkspaceMode::ChatFirst);
    assert_eq!(
        layout.pane_order(),
        [PaneSlot::Resources, PaneSlot::Chat, PaneSlot::Canvas]
    );
    assert_eq!(layout.mode().center_slot(), PaneSlot::Chat);
    assert_eq!(layout.mode().right_slot(), PaneSlot::Canvas);

    let toggled = layout.toggle_mode();
    assert_eq!(toggled, WorkspaceMode::EditorFirst);
    assert_eq!(layout.mode(), WorkspaceMode::EditorFirst);
    assert_eq!(
        layout.pane_order(),
        [PaneSlot::Resources, PaneSlot::Canvas, PaneSlot::Chat]
    );
    assert_eq!(layout.mode().center_slot(), PaneSlot::Canvas);
    assert_eq!(layout.mode().right_slot(), PaneSlot::Chat);

    let back = layout.toggle_mode();
    assert_eq!(back, WorkspaceMode::ChatFirst);
    assert_eq!(
        layout.pane_order(),
        [PaneSlot::Resources, PaneSlot::Chat, PaneSlot::Canvas]
    );
}

#[test]
fn toggling_workspace_mode_preserves_selection_and_left_width() {
    let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
    layout.set_left_width(310.0);
    {
        let sel = layout.selection_mut();
        sel.selected_deliverable_id = Some("deliv-reel-01".to_string());
        sel.selected_layer_id = Some("layer-captions-02".to_string());
        sel.active_resource_section = ResourceSection::Layers;
        sel.active_chat_tab = ChatPaneTab::CopyDoc;
    }

    layout.toggle_mode();
    assert_eq!(layout.mode(), WorkspaceMode::EditorFirst);
    assert!((layout.resolved_widths().left - 310.0).abs() < 0.5);
    assert_eq!(
        layout.selection().selected_deliverable_id.as_deref(),
        Some("deliv-reel-01")
    );
    assert_eq!(
        layout.selection().selected_layer_id.as_deref(),
        Some("layer-captions-02")
    );
    assert_eq!(
        layout.selection().active_resource_section,
        ResourceSection::Layers
    );
    assert_eq!(layout.selection().active_chat_tab, ChatPaneTab::CopyDoc);

    layout.toggle_mode();
    assert_eq!(layout.mode(), WorkspaceMode::ChatFirst);
    assert!((layout.resolved_widths().left - 310.0).abs() < 0.5);
    assert_eq!(
        layout.selection().active_resource_section,
        ResourceSection::Layers
    );
    assert_eq!(layout.selection().active_chat_tab, ChatPaneTab::CopyDoc);
}

#[test]
fn editor_first_gives_canvas_larger_default_width_than_chat_first() {
    let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
    let chat_first = layout.resolved_widths();
    assert!((chat_first.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);

    layout.set_mode(WorkspaceMode::EditorFirst);
    let editor_first = layout.resolved_widths();
    assert!((editor_first.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);

    // In Editor-First, center is Canvas and must be wider than Chat-First's right Canvas slot
    // and wider than Editor-First's right Chat/Inspector slot.
    assert!(
        editor_first.center > chat_first.right,
        "Editor-First center canvas ({}) must be wider than Chat-First right canvas ({})",
        editor_first.center,
        chat_first.right
    );
    assert!(
        editor_first.center > editor_first.right,
        "Editor-First center canvas ({}) must be wider than right chat/inspector ({})",
        editor_first.center,
        editor_first.right
    );
}

#[test]
fn pane_splitter_resize_clamps_smoothly_within_min_max_bounds() {
    let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);

    // Normal positive drag on left splitter
    let start_left = layout.resolved_widths().left;
    layout.resize_splitter_from_start(SplitterHandle::LeftCenter, start_left, 64.0);
    let w = layout.resolved_widths();
    assert!((w.left - (start_left + 64.0)).abs() < 1e-3);
    assert!(w.center >= MIN_CENTER_WIDTH - 1e-3);
    assert!((w.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);

    // Extreme positive drag on left splitter must clamp without collapsing center
    layout.resize_splitter_from_start(SplitterHandle::LeftCenter, start_left, 10_000.0);
    let w_max_left = layout.resolved_widths();
    assert!(w_max_left.left <= MAX_LEFT_WIDTH + 1e-3);
    assert!(w_max_left.center >= MIN_CENTER_WIDTH - 1e-3);
    assert!(w_max_left.right >= MIN_RIGHT_WIDTH - 1e-3);
    assert!((w_max_left.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);

    // Extreme negative drag on left splitter must clamp at MIN_LEFT_WIDTH
    layout.resize_splitter_from_start(SplitterHandle::LeftCenter, start_left, -10_000.0);
    let w_min_left = layout.resolved_widths();
    assert!((w_min_left.left - MIN_LEFT_WIDTH).abs() < 1e-3);
    assert!(w_min_left.center >= MIN_CENTER_WIDTH - 1e-3);

    // Extreme left drag on right splitter (growing right pane) must clamp without collapsing center
    let start_right = layout.resolved_widths().right;
    layout.resize_splitter_from_start(SplitterHandle::CenterRight, start_right, -10_000.0);
    let w_max_right = layout.resolved_widths();
    assert!(w_max_right.right <= MAX_RIGHT_WIDTH + 1e-3);
    assert!(w_max_right.center >= MIN_CENTER_WIDTH - 1e-3);
    assert!(w_max_right.left >= MIN_LEFT_WIDTH - 1e-3);
    assert!((w_max_right.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);

    // Extreme right drag on right splitter (shrinking right pane) must clamp at MIN_RIGHT_WIDTH
    layout.resize_splitter_from_start(SplitterHandle::CenterRight, start_right, 10_000.0);
    let w_min_right = layout.resolved_widths();
    assert!((w_min_right.right - MIN_RIGHT_WIDTH).abs() < 1e-3);
    assert!(w_min_right.center >= MIN_CENTER_WIDTH - 1e-3);
    assert!((w_min_right.total() - DEFAULT_WINDOW_WIDTH).abs() < 1e-3);
}

#[test]
fn fluent_workspace_mode_labels_tooltips_and_slot_copy_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let localized_keys = [
        "layout-mode-switcher-label",
        WorkspaceMode::ChatFirst.label_key(),
        WorkspaceMode::ChatFirst.tooltip_key(),
        WorkspaceMode::EditorFirst.label_key(),
        WorkspaceMode::EditorFirst.tooltip_key(),
        SplitterHandle::LeftCenter.label_key(),
        SplitterHandle::LeftCenter.tooltip_key(),
        SplitterHandle::CenterRight.label_key(),
        SplitterHandle::CenterRight.tooltip_key(),
        PaneSlot::Resources.title_key(WorkspaceMode::ChatFirst),
        PaneSlot::Resources.subtitle_key(WorkspaceMode::ChatFirst),
        PaneSlot::Chat.title_key(WorkspaceMode::ChatFirst),
        PaneSlot::Chat.subtitle_key(WorkspaceMode::ChatFirst),
        PaneSlot::Chat.title_key(WorkspaceMode::EditorFirst),
        PaneSlot::Chat.subtitle_key(WorkspaceMode::EditorFirst),
        PaneSlot::Canvas.title_key(WorkspaceMode::ChatFirst),
        PaneSlot::Canvas.subtitle_key(WorkspaceMode::ChatFirst),
        PaneSlot::Canvas.title_key(WorkspaceMode::EditorFirst),
        PaneSlot::Canvas.subtitle_key(WorkspaceMode::EditorFirst),
        "pane-canvas-mode-compact",
        "pane-canvas-mode-expanded",
        "pane-viewport-ready-title",
        "pane-viewport-ready-subtitle",
        "pane-timeline-compact-heading",
        "pane-timeline-multitrack-heading",
        "timeline-track-video",
        "timeline-track-audio",
        "timeline-track-captions",
        "resource-section-deliverables",
        "resource-section-layers",
        "resource-section-media",
        "resource-section-brand-presets",
        "resource-section-skills",
        "resource-slot-ready-hint",
        "chat-tab-copy",
        "chat-slot-ready-hint",
        "chat-composer-placeholder",
    ];

    let mut en_values = Vec::new();
    for key in localized_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing en Fluent translation for `{key}`, got `{val}`"
        );
        assert!(
            !val.contains('\u{2068}') && !val.contains('\u{2069}'),
            "en translation for `{key}` leaked bidi isolate marks: {val:?}"
        );
        en_values.push((key, val));
    }

    catalog.set_locale("es").expect("switch catalog to es");
    for (key, en_val) in en_values {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing es Fluent translation for `{key}`, got `{es_val}`"
        );
        assert!(
            !es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'),
            "es translation for `{key}` leaked bidi isolate marks: {es_val:?}"
        );
        // Technical loanwords like "Audio" may legitimately match across en/es,
        // while mode labels, tooltips, splitter hints, and pane headings must translate.
        if !matches!(key, "timeline-track-audio") {
            assert_ne!(
                en_val, es_val,
                "Fluent key `{key}` must localize between en and es (both were `{en_val}`)"
            );
        }
    }
}

#[test]
fn adversarial_splitter_handles_nan_infinity_and_extreme_viewport_widths() {
    let mut layout = WorkspaceLayout::new(f32::NAN);
    let w = layout.resolved_widths();
    assert!(w.left.is_finite() && w.center.is_finite() && w.right.is_finite());
    assert!(w.left >= MIN_LEFT_WIDTH && w.center >= MIN_CENTER_WIDTH && w.right >= MIN_RIGHT_WIDTH);

    // Non-finite drags and widths must be ignored safely without corrupting state
    let before = layout.resolved_widths();
    layout.set_left_width(f32::NAN);
    layout.set_left_width(f32::INFINITY);
    layout.set_right_width(f32::NEG_INFINITY);
    layout.resize_splitter_from_start(SplitterHandle::LeftCenter, f32::NAN, 50.0);
    layout.resize_splitter_from_start(SplitterHandle::CenterRight, 400.0, f32::INFINITY);
    assert_eq!(layout.resolved_widths(), before);

    // Extreme tiny viewport below sum of minimums must degrade safely without negative/NaN widths
    layout.set_viewport_width(120.0);
    let tiny = layout.resolved_widths();
    assert!(tiny.left.is_finite() && tiny.left >= 0.0);
    assert!(tiny.center.is_finite() && tiny.center >= 0.0);
    assert!(tiny.right.is_finite() && tiny.right >= 0.0);

    // Zero or negative viewport must remain finite and non-negative
    layout.set_viewport_width(-500.0);
    let neg = layout.resolved_widths();
    assert!(neg.left.is_finite() && neg.left >= 0.0);
    assert!(neg.center.is_finite() && neg.center >= 0.0);
    assert!(neg.right.is_finite() && neg.right >= 0.0);

    // Ultrawide viewport preserves exact sum and respects min/max bounds
    layout.set_viewport_width(3840.0);
    let wide = layout.resolved_widths();
    assert!(wide.left >= MIN_LEFT_WIDTH && wide.left <= MAX_LEFT_WIDTH);
    assert!(wide.right >= MIN_RIGHT_WIDTH && wide.right <= MAX_RIGHT_WIDTH);
    assert!(wide.center >= MIN_CENTER_WIDTH);
    assert!((wide.total() - 3840.0).abs() < 1e-2);

    // Invalid CLI mode strings return None without panicking
    assert_eq!(WorkspaceMode::from_cli_arg(""), None);
    assert_eq!(WorkspaceMode::from_cli_arg("unknown-mode"), None);
    assert_eq!(
        WorkspaceMode::from_cli_arg("chat-first"),
        Some(WorkspaceMode::ChatFirst)
    );
    assert_eq!(
        WorkspaceMode::from_cli_arg("editor-first"),
        Some(WorkspaceMode::EditorFirst)
    );
}

#[test]
fn adversarial_layout_module_preserves_layer_firewall() {
    let layout_rs = repo_root()
        .join("crates")
        .join("zonda-ui")
        .join("src")
        .join("layout.rs");
    let content = fs::read_to_string(&layout_rs).expect("read layout.rs");
    for forbidden in ["zonda_engine", "zondad"] {
        assert!(
            !content.contains(forbidden),
            "layout.rs must not reference `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !content.contains(&forbidden),
            "layout.rs must not contain `{forbidden}`"
        );
    }
}

#[test]
fn headless_rune_workspace_toggle_splitter_resize_i18n_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("LaunchCampaign");
    init_project_in_dir(&project_dir, "Launch Campaign Q2", "2026-12-15T00:00:00Z")
        .expect("init active project");

    // --- Run 1: Default Chat-First mode with active Project (`en`) ---
    let chat_tree_path = tmp.path().join("chat_first_en.json");
    let chat_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--tree",
            chat_tree_path.to_str().expect("chat tree str"),
            "--fps",
            "120",
            "--at",
            "0.2",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui chat-first");
    let chat_stderr = String::from_utf8_lossy(&chat_out.stderr);
    assert!(
        chat_out.status.success(),
        "zonda-ui chat-first failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&chat_out.stdout),
        chat_stderr
    );

    let chat_tree: Value =
        serde_json::from_str(&fs::read_to_string(&chat_tree_path).expect("read chat tree"))
            .expect("parse chat tree json");
    assert_eq!(
        chat_tree["warnings"],
        Value::Array(vec![]),
        "Chat-First tree must have zero warnings, got: {}",
        chat_tree["warnings"]
    );

    let r_res = element_rect(&chat_tree, PaneSlot::Resources.element_key());
    let r_chat = element_rect(&chat_tree, PaneSlot::Chat.element_key());
    let r_canvas = element_rect(&chat_tree, PaneSlot::Canvas.element_key());
    assert!(
        r_res[0] < r_chat[0] && r_chat[0] < r_canvas[0],
        "Chat-First must order panes Left(Resources) < Center(Chat) < Right(Canvas), got rects: res={r_res:?}, chat={r_chat:?}, canvas={r_canvas:?}"
    );
    assert!(r_res[2] >= f64::from(MIN_LEFT_WIDTH) - 1.0);
    assert!(r_chat[2] >= f64::from(MIN_CENTER_WIDTH) - 1.0);
    assert!(r_canvas[2] >= f64::from(MIN_RIGHT_WIDTH) - 1.0);

    // Tooltips (.help) and mode labels must be present in English tree
    let btn_chat = find_element(&chat_tree, "mode-btn-chat-first").expect("mode-btn-chat-first");
    let btn_editor =
        find_element(&chat_tree, "mode-btn-editor-first").expect("mode-btn-editor-first");
    assert!(
        btn_chat
            .get("help")
            .and_then(Value::as_str)
            .is_some_and(|h| !h.is_empty()),
        "mode-btn-chat-first must carry a localized Fluent tooltip"
    );
    assert!(
        btn_editor
            .get("help")
            .and_then(Value::as_str)
            .is_some_and(|h| !h.is_empty()),
        "mode-btn-editor-first must carry a localized Fluent tooltip"
    );

    let mut chat_texts = Vec::new();
    collect_tree_strings(&chat_tree, &mut chat_texts);
    assert!(
        chat_texts.iter().any(|t| t.contains("Launch Campaign Q2")),
        "Chat-First must render active project title"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&chat_stderr)
            .expect("expected Rune frame-budget summary in chat-first stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Chat-First had frames > 8.33 ms:\n{chat_stderr}");
    }

    // --- Run 2: 1-click toggle Chat-First -> Editor-First (`en`) + golden ---
    let to_editor_script = tmp.path().join("to_editor.json");
    fs::write(
        &to_editor_script,
        r#"[{"t": 0.06, "type": "tap", "key": "mode-btn-editor-first"}]"#,
    )
    .expect("write to_editor script");

    let editor_en_snap = tmp.path().join("editor_first_en.png");
    let editor_en_tree_path = tmp.path().join("editor_first_en.json");
    let ed_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            to_editor_script.to_str().expect("script str"),
            "--snap",
            editor_en_snap.to_str().expect("snap str"),
            "--tree",
            editor_en_tree_path.to_str().expect("tree str"),
            "--fps",
            "120",
            "--at",
            "0.25",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui editor-first en");
    let ed_stderr = String::from_utf8_lossy(&ed_out.stderr);
    assert!(
        ed_out.status.success(),
        "zonda-ui editor-first en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ed_out.stdout),
        ed_stderr
    );

    let ed_tree: Value =
        serde_json::from_str(&fs::read_to_string(&editor_en_tree_path).expect("read ed tree"))
            .expect("parse ed tree json");
    assert_eq!(
        ed_tree["warnings"],
        Value::Array(vec![]),
        "Editor-First en tree must have zero warnings, got: {}",
        ed_tree["warnings"]
    );

    let e_res = element_rect(&ed_tree, PaneSlot::Resources.element_key());
    let e_canvas = element_rect(&ed_tree, PaneSlot::Canvas.element_key());
    let e_chat = element_rect(&ed_tree, PaneSlot::Chat.element_key());
    assert!(
        e_res[0] < e_canvas[0] && e_canvas[0] < e_chat[0],
        "Editor-First must order panes Left(Resources) < Center(Canvas) < Right(Chat), got rects: res={e_res:?}, canvas={e_canvas:?}, chat={e_chat:?}"
    );
    assert!(
        e_canvas[2] > e_chat[2],
        "Editor-First Center Canvas ({}) must be wider than Right Chat & Inspector ({})",
        e_canvas[2],
        e_chat[2]
    );
    let mut ed_texts = Vec::new();
    collect_tree_strings(&ed_tree, &mut ed_texts);
    assert!(
        ed_texts.iter().any(|t| t.contains("Launch Campaign Q2")),
        "Editor-First toggle must preserve active Project title"
    );

    let update_goldens = std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let ed_en_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2a_editor_first_en_golden.png");
    if update_goldens {
        fs::copy(&editor_en_snap, &ed_en_golden_path).expect("write Editor-First EN golden");
    }
    assert!(
        ed_en_golden_path.is_file(),
        "missing Editor-First EN snapshot golden at {}",
        ed_en_golden_path.display()
    );
    let ed_en_img = image::open(&editor_en_snap).expect("open editor_first_en.png");
    let ed_en_golden = image::open(&ed_en_golden_path).expect("open editor_first_en golden");
    let (ed_psnr, ed_max_delta) = compute_psnr_and_max_delta(&ed_en_img, &ed_en_golden);
    assert!(
        ed_max_delta <= 2 || ed_psnr >= 45.0,
        "Editor-First EN snapshot drifted from golden: max_delta={ed_max_delta}, psnr={ed_psnr:.2} dB"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&ed_stderr)
            .expect("expected Rune frame-budget summary in editor-first en stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Editor-First EN had frames > 8.33 ms:\n{ed_stderr}");
    }

    // --- Run 3: Selection preservation + splitter drags + clamp bounds + toggle back ---
    let resize_script = tmp.path().join("resize_and_preserve.json");
    fs::write(
        &resize_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "chat-tab-copy", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "mode-btn-editor-first", "hold": 0.02},
            {"t": 0.22, "type": "drag", "key": "splitter-left-center", "dx": 70, "dur": 0.06},
            {"t": 0.34, "type": "drag", "key": "splitter-center-right", "dx": -60, "dur": 0.06},
            {"t": 0.46, "type": "drag", "key": "splitter-left-center", "dx": 800, "dur": 0.06},
            {"t": 0.58, "type": "drag", "key": "splitter-left-center", "dx": -800, "dur": 0.06},
            {"t": 0.70, "type": "tap", "key": "mode-btn-chat-first", "hold": 0.02}
        ]"#,
    )
    .expect("write resize_and_preserve script");

    let resize_tree_base = tmp.path().join("resize_tree.json");
    let resize_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            resize_script.to_str().expect("resize script str"),
            "--tree",
            resize_tree_base.to_str().expect("resize tree str"),
            "--tree-at",
            "0.32,0.44,0.56,0.68,0.78",
            "--fps",
            "120",
            "--at",
            "0.80",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui resize script");
    let resize_stderr = String::from_utf8_lossy(&resize_out.stderr);
    assert!(
        resize_out.status.success(),
        "zonda-ui resize script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&resize_out.stdout),
        resize_stderr
    );

    let read_tree_at = |idx: usize| -> Value {
        let p = tmp.path().join(format!("resize_tree.{idx}.json"));
        let val: Value =
            serde_json::from_str(&fs::read_to_string(&p).expect("read tree-at")).expect("json");
        assert_eq!(
            val["warnings"],
            Value::Array(vec![]),
            "resize checkpoint {idx} must have zero warnings, got: {}",
            val["warnings"]
        );
        val
    };

    // Checkpoint 0 (after +70px drag on left splitter): resources pane widened smoothly
    let t0 = read_tree_at(0);
    let t0_res = element_rect(&t0, PaneSlot::Resources.element_key());
    assert!(
        t0_res[2] > 305.0,
        "dragging splitter-left-center +70px must widen Resources pane, got width {}",
        t0_res[2]
    );

    // Checkpoint 1 (after -60px drag on right splitter): right Chat/Inspector pane widened smoothly
    let t1 = read_tree_at(1);
    let t1_chat = element_rect(&t1, PaneSlot::Chat.element_key());
    assert!(
        t1_chat[2] > 365.0,
        "dragging splitter-center-right -60px must widen Right pane, got width {}",
        t1_chat[2]
    );

    // Checkpoint 2 (after +800px overshoot on left splitter): clamped within MAX_LEFT_WIDTH & Center >= MIN_CENTER_WIDTH
    let t2 = read_tree_at(2);
    let t2_res = element_rect(&t2, PaneSlot::Resources.element_key());
    let t2_canvas = element_rect(&t2, PaneSlot::Canvas.element_key());
    assert!(
        t2_res[2] <= f64::from(MAX_LEFT_WIDTH) + 1.5,
        "left splitter overshoot must clamp to <= MAX_LEFT_WIDTH, got {}",
        t2_res[2]
    );
    assert!(
        t2_canvas[2] >= f64::from(MIN_CENTER_WIDTH) - 1.5,
        "left splitter overshoot must not collapse Center below MIN_CENTER_WIDTH, got {}",
        t2_canvas[2]
    );

    // Checkpoint 3 (after -800px undershoot on left splitter): clamped at >= MIN_LEFT_WIDTH
    let t3 = read_tree_at(3);
    let t3_res = element_rect(&t3, PaneSlot::Resources.element_key());
    assert!(
        t3_res[2] >= f64::from(MIN_LEFT_WIDTH) - 1.5 && t3_res[2] <= f64::from(MIN_LEFT_WIDTH) + 2.0,
        "left splitter undershoot must clamp at MIN_LEFT_WIDTH, got {}",
        t3_res[2]
    );

    // Checkpoint 4 (after toggling back to Chat-First): pane order restored + selection & Project preserved
    let t4 = read_tree_at(4);
    let t4_res = element_rect(&t4, PaneSlot::Resources.element_key());
    let t4_chat = element_rect(&t4, PaneSlot::Chat.element_key());
    let t4_canvas = element_rect(&t4, PaneSlot::Canvas.element_key());
    assert!(
        t4_res[0] < t4_chat[0] && t4_chat[0] < t4_canvas[0],
        "toggling back to Chat-First must restore Left(Resources) < Center(Chat) < Right(Canvas)"
    );
    let layers_row = find_element(&t4, "resource-slot-layers").expect("resource-slot-layers");
    assert_eq!(
        layers_row.get("itemSelected").and_then(Value::as_bool),
        Some(true),
        "active resource section selection (Layers) must survive Chat-First <-> Editor-First toggles"
    );
    let copy_tab = find_element(&t4, "chat-tab-copy").expect("chat-tab-copy");
    assert_eq!(
        copy_tab.get("itemSelected").and_then(Value::as_bool),
        Some(true),
        "active chat tab selection (Copy) must survive Chat-First <-> Editor-First toggles"
    );
    let mut t4_texts = Vec::new();
    collect_tree_strings(&t4, &mut t4_texts);
    assert!(
        t4_texts.iter().any(|t| t.contains("Launch Campaign Q2")),
        "active Project title must remain preserved after round-trip toggle and splitter drags"
    );

    // --- Run 4: Spanish (`es`) live switch + Editor-First toggle + golden ---
    let es_editor_script = tmp.path().join("es_editor.json");
    fs::write(
        &es_editor_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "locale-btn-es", "hold": 0.02},
            {"t": 0.12, "type": "tap", "key": "mode-btn-editor-first", "hold": 0.02}
        ]"#,
    )
    .expect("write es_editor script");

    let editor_es_snap = tmp.path().join("editor_first_es.png");
    let editor_es_tree_path = tmp.path().join("editor_first_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            es_editor_script.to_str().expect("es script str"),
            "--snap",
            editor_es_snap.to_str().expect("es snap str"),
            "--tree",
            editor_es_tree_path.to_str().expect("es tree str"),
            "--fps",
            "120",
            "--at",
            "0.28",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui editor-first es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui editor-first es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree: Value =
        serde_json::from_str(&fs::read_to_string(&editor_es_tree_path).expect("read es tree"))
            .expect("parse es tree json");
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "Editor-First es tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );

    let es_res = element_rect(&es_tree, PaneSlot::Resources.element_key());
    let es_canvas = element_rect(&es_tree, PaneSlot::Canvas.element_key());
    let es_chat = element_rect(&es_tree, PaneSlot::Chat.element_key());
    assert!(es_res[0] < es_canvas[0] && es_canvas[0] < es_chat[0]);

    let es_btn_chat = find_element(&es_tree, "mode-btn-chat-first").expect("es mode-btn-chat-first");
    let es_btn_editor =
        find_element(&es_tree, "mode-btn-editor-first").expect("es mode-btn-editor-first");
    assert_ne!(
        btn_chat.get("help"),
        es_btn_chat.get("help"),
        "Chat-First tooltip must localize between en and es"
    );
    assert_ne!(
        btn_editor.get("help"),
        es_btn_editor.get("help"),
        "Editor-First tooltip must localize between en and es"
    );

    let mut es_catalog = I18nCatalog::bundled().expect("bundled catalog");
    es_catalog.set_locale("es").expect("es");
    let expected_es_editor_label = es_catalog.lookup(WorkspaceMode::EditorFirst.label_key());
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t == &expected_es_editor_label),
        "Spanish tree must contain localized Editor-First label `{expected_es_editor_label}`"
    );

    let ed_es_golden_path = root
        .join("tests")
        .join("snapshots")
        .join("u2a_editor_first_es_golden.png");
    if update_goldens {
        fs::copy(&editor_es_snap, &ed_es_golden_path).expect("write Editor-First ES golden");
    }
    assert!(
        ed_es_golden_path.is_file(),
        "missing Editor-First ES snapshot golden at {}",
        ed_es_golden_path.display()
    );
    let ed_es_img = image::open(&editor_es_snap).expect("open editor_first_es.png");
    let ed_es_golden = image::open(&ed_es_golden_path).expect("open editor_first_es golden");
    let (es_psnr, es_max_delta) = compute_psnr_and_max_delta(&ed_es_img, &ed_es_golden);
    assert!(
        es_max_delta <= 2 || es_psnr >= 45.0,
        "Editor-First ES snapshot drifted from golden: max_delta={es_max_delta}, psnr={es_psnr:.2} dB"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&es_stderr)
            .expect("expected Rune frame-budget summary in editor-first es stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Editor-First ES had frames > 8.33 ms:\n{es_stderr}");
    }

    // Confirm SPLITTER_WIDTH constant is used consistently in the layout
    let s_left = element_rect(&chat_tree, SplitterHandle::LeftCenter.element_key());
    assert!(
        (s_left[2] - f64::from(SPLITTER_WIDTH)).abs() < 1.0,
        "splitter-left-center width must match SPLITTER_WIDTH ({SPLITTER_WIDTH}), got {}",
        s_left[2]
    );

    shutdown_test_daemon(&runtime_dir);
}
