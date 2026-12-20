//! Frozen acceptance tests for Issue #143 (`zonda-ui` dynamic scaling text safe-margin & overflow warning):
//! - Proportional text safe-margin frame around selected or overflowing Text layers scaling
//!   accurately across canvas zoom, pan, and viewport/canvas resize.
//! - Normal vs. OverflowWarning highlight state + compact Inspector overflow warning badge.
//! - Generic BCP-47 Fluent `.ftl` localization (`en` & `es`, zero hardcoded strings).
//! - Headless `zonda-ui` `--snap` / `--tree` / `--script` verification with `warnings == []`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, TextAlignment, TextStyle, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_ui::canvas_transform::{
    CanvasViewportTransform, MIN_TEXT_SAFE_MARGIN_CANVAS_PX, TEXT_SAFE_MARGIN_FONT_RATIO,
    TEXT_SAFE_MARGIN_FRAME_KEY_PREFIX, TextSafeMarginStatus, compute_text_safe_margin_overlays,
    text_overflow_badge_key, text_safe_margin_frame_key,
};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::inspector_view::{INSPECTOR_TEXT_OVERFLOW_BADGE_KEY, detect_text_layer_overflow};
use zonda_ui::layers::layer_item_key;

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        shutdown_test_daemon(&self.runtime_dir);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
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
    candidate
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

fn seed_text_overlay_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) = init_project_in_dir(
        project_dir,
        "Text Safe Margin Studio",
        "2026-12-20T10:00:00Z",
    )
    .expect("init text overlay project");

    let comp = Composition {
        id: "comp-text-qa".to_string(),
        name: "Typography Stage".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Hero Slide".to_string(),
                width: 800,
                height: 600,
                background: ColorRgba::from_u8(20, 24, 34, 255),
                layers: vec![
                    Layer {
                        id: "layer-headline-ok".to_string(),
                        name: "Clean Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 400.0,
                            y: 180.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "Zonda Studio".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "Liberation Sans".to_string(),
                                font_size: 36.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(248, 250, 252, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(360.0),
                            },
                        },
                    },
                    Layer {
                        id: "layer-headline-overflow".to_string(),
                        name: "Overflow Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 400.0,
                            y: 380.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "SUPERLONGUNBREAKABLEHEADLINETHATOVERFLOWSITSBOX".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "Liberation Sans".to_string(),
                                font_size: 36.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 220, 120, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(120.0),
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
                            x: 400.0,
                            y: 500.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "HIDDENUNBREAKABLEOVERFLOWTEXT".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "Liberation Sans".to_string(),
                                font_size: 40.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(80.0),
                            },
                        },
                    },
                ],
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-text-qa".to_string(),
        Deliverable {
            id: "deliv-text-qa".to_string(),
            name: "Hero Graphic".to_string(),
            composition_id: "comp-text-qa".to_string(),
            format: ExportFormat::Png,
            width: 800,
            height: 600,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save text overlay project");
    (canonical_dir, project)
}

fn first_page(project: &Project) -> &Page {
    match &project.compositions["comp-text-qa"].body {
        CompositionKind::Static { pages } => &pages[0],
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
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

fn read_tree(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read tree json"))
        .expect("parse tree json")
}

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} ± {tol}, got {actual}"
    );
}

#[test]
fn text_safe_margin_overlay_scales_accurately_across_zoom_pan_and_viewport_resize() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, project) = seed_text_overlay_project(&tmp.path().join("proj"));
    let page = first_page(&project);

    const {
        assert!(TEXT_SAFE_MARGIN_FONT_RATIO > 0.0 && TEXT_SAFE_MARGIN_FONT_RATIO < 1.0);
        assert!(MIN_TEXT_SAFE_MARGIN_CANVAS_PX > 0.0);
    }
    assert_eq!(
        text_safe_margin_frame_key("layer-headline-ok"),
        format!("{TEXT_SAFE_MARGIN_FRAME_KEY_PREFIX}layer-headline-ok")
    );
    assert_eq!(
        text_overflow_badge_key("layer-headline-overflow"),
        "canvas-text-overflow-badge-layer-headline-overflow"
    );

    let vp_1x = CanvasViewportTransform::fit([0.0, 0.0, 800.0, 600.0], 800, 600).expect("vp 1x");

    // 1. No selection -> ONLY the overflowing visible Text layer gets an overlay (hidden skipped!).
    let unselected = compute_text_safe_margin_overlays(&project, page, None, None, &vp_1x);
    assert_eq!(
        unselected.len(),
        1,
        "only visible overflowing text layer should emit overlay when nothing is selected: {unselected:?}"
    );
    let ov_overflow = &unselected[0];
    assert_eq!(ov_overflow.layer_id, "layer-headline-overflow");
    assert_eq!(ov_overflow.status, TextSafeMarginStatus::OverflowWarning);
    assert!(ov_overflow.overflow_x_px > 50.0);
    assert!(
        ov_overflow.safe_margin_canvas[2] > ov_overflow.text_bounds_canvas[2]
            && ov_overflow.safe_margin_canvas[3] > ov_overflow.text_bounds_canvas[3],
        "safe-margin frame must proportionally enclose the text bounds"
    );

    // 2. Selecting `layer-headline-ok` emits BOTH: Normal frame for selected + OverflowWarning for overflowing.
    let with_ok_selected = compute_text_safe_margin_overlays(
        &project,
        page,
        Some("layer-headline-ok"),
        None,
        &vp_1x,
    );
    assert_eq!(with_ok_selected.len(), 2);
    let ok_ov = with_ok_selected
        .iter()
        .find(|o| o.layer_id == "layer-headline-ok")
        .expect("selected normal text overlay");
    assert_eq!(ok_ov.status, TextSafeMarginStatus::Normal);
    assert_eq!(ok_ov.overflow_x_px, 0.0);
    assert_eq!(ok_ov.overflow_y_px, 0.0);

    // 3. Zoom 1.0x -> 2.0x doubles slot-local width & height accurately.
    let vp_2x = CanvasViewportTransform::new(
        [0.0, 0.0, 800.0, 600.0],
        800,
        600,
        2.0,
        [0.0, 0.0],
        [0.0, 0.0],
        1.0,
    )
    .expect("vp 2x");
    let at_2x = compute_text_safe_margin_overlays(
        &project,
        page,
        Some("layer-headline-ok"),
        None,
        &vp_2x,
    );
    let ok_2x = at_2x
        .iter()
        .find(|o| o.layer_id == "layer-headline-ok")
        .expect("ok at 2x");
    assert_approx(
        ok_2x.frame_slot_local[2],
        ok_ov.frame_slot_local[2] * 2.0,
        1.0,
        "2x zoom width scaling",
    );
    assert_approx(
        ok_2x.frame_slot_local[3],
        ok_ov.frame_slot_local[3] * 2.0,
        1.0,
        "2x zoom height scaling",
    );

    // 4. Pan by [+30, -20] shifts slot-local x/y by [+30, -20] without altering dimensions.
    let vp_panned = CanvasViewportTransform::new(
        [0.0, 0.0, 800.0, 600.0],
        800,
        600,
        1.0,
        [30.0, -20.0],
        [0.0, 0.0],
        1.0,
    )
    .expect("vp panned");
    let panned = compute_text_safe_margin_overlays(
        &project,
        page,
        Some("layer-headline-ok"),
        None,
        &vp_panned,
    );
    let ok_panned = panned
        .iter()
        .find(|o| o.layer_id == "layer-headline-ok")
        .expect("ok panned");
    assert_approx(
        ok_panned.frame_slot_local[0],
        ok_ov.frame_slot_local[0] + 30.0,
        1.0,
        "pan delta x",
    );
    assert_approx(
        ok_panned.frame_slot_local[1],
        ok_ov.frame_slot_local[1] - 20.0,
        1.0,
        "pan delta y",
    );
    assert_approx(
        ok_panned.frame_slot_local[2],
        ok_ov.frame_slot_local[2],
        1.0,
        "pan preserves width",
    );

    // 5. Viewport resize (800x600 -> 400x300) halves slot-local frame dimensions proportionally.
    let vp_half = CanvasViewportTransform::fit([0.0, 0.0, 400.0, 300.0], 800, 600).expect("vp half");
    let at_half = compute_text_safe_margin_overlays(
        &project,
        page,
        Some("layer-headline-ok"),
        None,
        &vp_half,
    );
    let ok_half = at_half
        .iter()
        .find(|o| o.layer_id == "layer-headline-ok")
        .expect("ok half");
    assert_approx(
        ok_half.frame_slot_local[2],
        ok_ov.frame_slot_local[2] * 0.5,
        1.0,
        "viewport resize width scaling",
    );
    assert_approx(
        ok_half.frame_slot_local[3],
        ok_ov.frame_slot_local[3] * 0.5,
        1.0,
        "viewport resize height scaling",
    );

    // 6. Inspector overflow helper detects overflow accurately and returns None for clean/empty text.
    let ok_layer = &page.layers[0];
    let ov_layer = &page.layers[1];
    assert_eq!(
        detect_text_layer_overflow(&project, page, ok_layer, ok_layer.transform),
        None
    );
    let detected = detect_text_layer_overflow(&project, page, ov_layer, ov_layer.transform)
        .expect("overflowing layer must report TextOverflowSummary");
    assert!(detected.overflow_x_px > 50.0);

    // Adversarial: non-finite transform override must not panic and safely degrades.
    let bad_transform = Transform2D {
        x: f32::NAN,
        y: 0.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    };
    assert_eq!(
        detect_text_layer_overflow(&project, page, ov_layer, bad_transform),
        None
    );
}

#[test]
fn fluent_i18n_catalog_provides_en_and_es_copy_for_text_safe_margin_and_overflow_warnings() {
    let en = I18nCatalog::bundled().expect("bundled en catalog");
    let mut es = I18nCatalog::bundled().expect("bundled catalog for es");
    es.set_locale("es").expect("switch to es");
    let mut fr = I18nCatalog::bundled().expect("bundled catalog for fr-FR fallback");
    fr.set_locale("fr-FR").expect("fallback to en");

    for plain_key in [
        "canvas-text-safe-margin-label",
        "canvas-text-overflow-warning-label",
        "inspector-text-overflow-badge",
    ] {
        let en_val = en.lookup(plain_key);
        let es_val = es.lookup(plain_key);
        let fr_val = fr.lookup(plain_key);
        assert!(
            !en_val.trim().is_empty() && en_val != plain_key,
            "missing EN Fluent key `{plain_key}`"
        );
        assert!(
            !es_val.trim().is_empty() && es_val != plain_key,
            "missing ES Fluent key `{plain_key}`"
        );
        assert_ne!(
            en_val, es_val,
            "Fluent key `{plain_key}` must have distinct EN and ES translations"
        );
        assert_eq!(
            en_val, fr_val,
            "unsupported locale fr-FR must fall back cleanly to EN for `{plain_key}`"
        );
    }

    let mut args = FluentArgs::new();
    args.set("dx", 42);
    args.set("dy", 12);
    for arg_key in ["canvas-text-overflow-badge", "inspector-text-overflow-detail"] {
        let en_val = en.lookup_args(arg_key, &args);
        let es_val = es.lookup_args(arg_key, &args);
        assert!(
            !en_val.trim().is_empty() && en_val != arg_key && en_val.contains("42"),
            "invalid EN Fluent arg key `{arg_key}`: `{en_val}`"
        );
        assert!(
            !es_val.trim().is_empty() && es_val != arg_key && es_val.contains("42"),
            "invalid ES Fluent arg key `{arg_key}`: `{es_val}`"
        );
        assert_ne!(en_val, es_val);
    }
}

#[test]
fn headless_ui_renders_text_safe_margin_frame_zoom_pan_and_inspector_overflow_badge_en_and_es() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");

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

    let (project_dir, _) = seed_text_overlay_project(&projects_dir.join("text-safe-margin"));

    let en_catalog = I18nCatalog::bundled().expect("en catalog");
    let mut es_catalog = I18nCatalog::bundled().expect("es catalog");
    es_catalog.set_locale("es").expect("set es");

    let overflow_frame_key = text_safe_margin_frame_key("layer-headline-overflow");
    let ok_frame_key = text_safe_margin_frame_key("layer-headline-ok");
    let overflow_layer_row_key = layer_item_key("page-1", "layer-headline-overflow");
    let ok_layer_row_key = layer_item_key("page-1", "layer-headline-ok");

    // Script:
    // t0 (0.08): initial load — `layer-headline-overflow` frame already rendered automatically!
    // 0.10: open Layers sidebar -> 0.16: select `layer-headline-overflow` -> 0.22: open Inspector tab
    // t1 (0.28): Inspector shows `inspector-text-overflow-badge`, frame at 1x zoom
    // 0.32: Mod+= (zoom in 1.25x) -> 0.36: Alt+Left (pan +40pt)
    // t2 (0.44): frame scaled up ~1.25x and panned!
    // 0.48: Mod+0 (reset zoom/pan) -> 0.54: select `layer-headline-ok`
    // final (0.64): `layer-headline-ok` shows normal safe-margin frame, Inspector hides overflow badge!
    let script_path = tmp.path().join("text_safe_margin_script.json");
    fs::write(
        &script_path,
        serde_json::json!([
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": overflow_layer_row_key, "hold": 0.02},
            {"t": 0.22, "type": "tap", "key": "chat-tab-inspector", "hold": 0.02},
            {"t": 0.32, "type": "key", "name": "=", "cmd": true},
            {"t": 0.36, "type": "key", "name": "Left", "alt": true},
            {"t": 0.48, "type": "key", "name": "0", "cmd": true},
            {"t": 0.54, "type": "tap", "key": ok_layer_row_key, "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write headless script");

    // --- Run 1: English (`--locale en`) ---
    let en_snap = tmp.path().join("b2_text_safe_margin_en.png");
    let en_tree_base = tmp.path().join("b2_text_safe_margin_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            script_path.to_str().expect("script"),
            "--snap",
            en_snap.to_str().expect("snap"),
            "--tree",
            en_tree_base.to_str().expect("tree"),
            "--tree-at",
            "0.08,0.28,0.44",
            "--fps",
            "120",
            "--at",
            "0.64",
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
            project_dir.to_str().expect("project"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run headless zonda-ui (en)");
    assert!(
        en_out.status.success(),
        "headless zonda-ui (en) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        String::from_utf8_lossy(&en_out.stderr)
    );

    let t0_initial = read_tree(&tmp.path().join("b2_text_safe_margin_en.0.json"));
    let t1_overflow_inspector = read_tree(&tmp.path().join("b2_text_safe_margin_en.1.json"));
    let t2_zoomed_panned = read_tree(&tmp.path().join("b2_text_safe_margin_en.2.json"));
    let t3_ok_selected = read_tree(&en_tree_base);

    for (label, tree) in [
        ("t0 initial", &t0_initial),
        ("t1 overflow inspector", &t1_overflow_inspector),
        ("t2 zoomed & panned", &t2_zoomed_panned),
        ("t3 clean text selected", &t3_ok_selected),
    ] {
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "headless EN tree `{label}` must have zero warnings, got: {}",
            tree["warnings"]
        );
    }

    // t0: overflowing text layer shows safe-margin warning frame even before selection!
    assert!(
        find_element(&t0_initial, &overflow_frame_key).is_some(),
        "overflowing text layer must render `{overflow_frame_key}` automatically"
    );
    assert!(
        find_element(&t0_initial, &ok_frame_key).is_none(),
        "unselected non-overflowing text layer must not clutter canvas before selection"
    );

    // t1: Inspector displays localized EN overflow badge while `layer-headline-overflow` is selected.
    assert!(
        find_element(&t1_overflow_inspector, INSPECTOR_TEXT_OVERFLOW_BADGE_KEY).is_some(),
        "Inspector must render `{INSPECTOR_TEXT_OVERFLOW_BADGE_KEY}` when overflowing Text layer is selected"
    );
    let mut t1_texts = Vec::new();
    collect_tree_strings(&t1_overflow_inspector, &mut t1_texts);
    let en_badge_copy = en_catalog.lookup("inspector-text-overflow-badge");
    assert!(
        t1_texts.iter().any(|s| s.contains(&en_badge_copy)),
        "Inspector tree must display EN Fluent overflow badge `{en_badge_copy}`, got: {t1_texts:?}"
    );

    // t1 -> t2: zoom (1.25x) & pan (+40pt) scale and translate the safe-margin frame cleanly.
    let rect_1x = element_rect(&t1_overflow_inspector, &overflow_frame_key);
    let rect_zoomed = element_rect(&t2_zoomed_panned, &overflow_frame_key);
    assert!(
        rect_zoomed[2] > rect_1x[2] * 1.15 && rect_zoomed[3] > rect_1x[3] * 1.15,
        "text safe-margin frame must scale up under 1.25x zoom (before={rect_1x:?}, after={rect_zoomed:?})"
    );
    assert!(
        (rect_zoomed[0] - rect_1x[0]).abs() > 10.0,
        "text safe-margin frame must track canvas pan/zoom origin (before={rect_1x:?}, after={rect_zoomed:?})"
    );

    // t3: selecting clean text layer renders its normal safe-margin frame and clears Inspector overflow badge.
    assert!(
        find_element(&t3_ok_selected, &ok_frame_key).is_some(),
        "selecting clean text layer must render `{ok_frame_key}`"
    );
    assert!(
        find_element(&t3_ok_selected, INSPECTOR_TEXT_OVERFLOW_BADGE_KEY).is_none(),
        "selecting clean text layer must NOT show `{INSPECTOR_TEXT_OVERFLOW_BADGE_KEY}` in Inspector"
    );

    // --- Run 2: Spanish (`--locale es`) ---
    let es_script = tmp.path().join("text_safe_margin_es.json");
    fs::write(
        &es_script,
        serde_json::json!([
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": overflow_layer_row_key, "hold": 0.02},
            {"t": 0.22, "type": "tap", "key": "chat-tab-inspector", "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write es script");

    let es_snap = tmp.path().join("b2_text_safe_margin_es.png");
    let es_tree_path = tmp.path().join("b2_text_safe_margin_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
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
            "0.32",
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
            project_dir.to_str().expect("project"),
            "--locale",
            "es",
        ])
        .output()
        .expect("run headless zonda-ui (es)");
    assert!(
        es_out.status.success(),
        "headless zonda-ui (es) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        String::from_utf8_lossy(&es_out.stderr)
    );

    let es_tree = read_tree(&es_tree_path);
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "headless ES tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    assert!(
        find_element(&es_tree, &overflow_frame_key).is_some(),
        "ES tree must render `{overflow_frame_key}`"
    );
    assert!(
        find_element(&es_tree, INSPECTOR_TEXT_OVERFLOW_BADGE_KEY).is_some(),
        "ES tree must render `{INSPECTOR_TEXT_OVERFLOW_BADGE_KEY}`"
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    let es_badge_copy = es_catalog.lookup("inspector-text-overflow-badge");
    assert!(
        es_texts.iter().any(|s| s.contains(&es_badge_copy)),
        "ES tree must display Spanish Fluent overflow badge `{es_badge_copy}`, got: {es_texts:?}"
    );
}
