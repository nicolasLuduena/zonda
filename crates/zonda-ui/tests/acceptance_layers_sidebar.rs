use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    Page, Project, TextAlignment, TextStyle, Timeline, Track, TrackKind, Transform2D,
    import_image_copy, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, DiffOp, Transaction};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::canvas_transform::CanvasManipulationState;
use zonda_ui::daemon::{
    BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror,
    WsEvent,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::layers::{
    ActiveCompositionLayerTree, CompositionLayerHierarchy, LayerNodeKind, LayerPageGroup,
    LayerReorderDirection, LayerTreeActionError, LayerTreeEntry, LayersPanelState, TimedClipNode,
    TimedTrackGroup, build_active_composition_layer_tree, build_reorder_layer_to_index_transaction,
    build_reorder_layer_transaction, build_toggle_layer_lock_transaction,
    build_toggle_layer_visibility_transaction, layer_item_key, layer_lock_key, layer_move_down_key,
    layer_move_up_key, layer_name_key, layer_page_group_key, layer_page_header_key,
    layer_page_toggle_key, layer_visibility_key, localize_layer_tree_action_error,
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
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

fn make_solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        *chunk = rgba;
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid rgba buffer");
    encode_png_bytes(&buf).expect("encode solid png")
}

/// Creates a deterministic multi-page static Project for Left Sidebar Layers tree testing:
/// - `comp-layers` (`Carousel Deck`):
///   - `page-1` (`Cover Slide`):
///     - `doc_index 0` (bottom / stacking_rank 2): `layer-bg` (`Hero Backdrop`, Image)
///     - `doc_index 1` (middle / stacking_rank 1): `layer-title` (`Main Headline`, Text)
///     - `doc_index 2` (top    / stacking_rank 0): `layer-badge` (`Corner Badge`, Image)
///   - `page-2` (`Detail Slide`):
///     - `doc_index 0` (top    / stacking_rank 0): `layer-card` (`Feature Card`, Image)
fn create_layers_workspace_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Layers Studio", "2026-12-16T00:00:00Z")
            .expect("init layers studio project");

    let bg_src = scratch_dir.join("hero_backdrop.png");
    let badge_src = scratch_dir.join("corner_badge.png");
    let card_src = scratch_dir.join("feature_card.png");
    fs::write(&bg_src, make_solid_png_bytes(260, 180, [30, 58, 138, 255])).expect("write bg png");
    fs::write(
        &badge_src,
        make_solid_png_bytes(56, 56, [16, 185, 129, 255]),
    )
    .expect("write badge png");
    fs::write(
        &card_src,
        make_solid_png_bytes(160, 100, [139, 92, 246, 255]),
    )
    .expect("write card png");

    let media_bg =
        import_image_copy(&canonical_dir, &bg_src, "media-bg", None).expect("import media-bg");
    let media_badge = import_image_copy(&canonical_dir, &badge_src, "media-badge", None)
        .expect("import media-badge");
    let media_card = import_image_copy(&canonical_dir, &card_src, "media-card", None)
        .expect("import media-card");
    project.media.insert(media_bg.id.clone(), media_bg);
    project.media.insert(media_badge.id.clone(), media_badge);
    project.media.insert(media_card.id.clone(), media_card);

    let comp = Composition {
        id: "comp-layers".to_string(),
        name: "Carousel Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Cover Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(22, 30, 44, 255),
                    layers: vec![
                        Layer {
                            id: "layer-bg".to_string(),
                            name: "Hero Backdrop".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 120.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-bg".to_string(),
                            },
                        },
                        Layer {
                            id: "layer-title".to_string(),
                            name: "Main Headline".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 110.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Text {
                                text: "Zonda Layers".to_string(),
                                language: "en".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 20.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: Some(180.0),
                                },
                            },
                        },
                        Layer {
                            id: "layer-badge".to_string(),
                            name: "Corner Badge".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 250.0,
                                y: 62.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: LayerKind::Image {
                                media_id: "media-badge".to_string(),
                            },
                        },
                    ],
                },
                Page {
                    id: "page-2".to_string(),
                    name: "Detail Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(20, 42, 38, 255),
                    layers: vec![Layer {
                        id: "layer-card".to_string(),
                        name: "Feature Card".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 120.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-card".to_string(),
                        },
                    }],
                },
            ],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);

    project.deliverables.insert(
        "deliv-layers".to_string(),
        Deliverable {
            id: "deliv-layers".to_string(),
            name: "Carousel Deck".to_string(),
            composition_id: "comp-layers".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save layers studio project");
    (canonical_dir, project)
}

fn page_layer_ids(project: &Project, comp_id: &str, page_id: &str) -> Vec<String> {
    match &project.compositions[comp_id].body {
        CompositionKind::Static { pages } => pages
            .iter()
            .find(|p| p.id == page_id)
            .expect("page exists")
            .layers
            .iter()
            .map(|l| l.id.clone())
            .collect(),
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
}

fn find_layer<'a>(project: &'a Project, comp_id: &str, page_id: &str, layer_id: &str) -> &'a Layer {
    match &project.compositions[comp_id].body {
        CompositionKind::Static { pages } => pages
            .iter()
            .find(|p| p.id == page_id)
            .expect("page exists")
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .expect("layer exists"),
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

fn rect_contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    inner[2] > 0.0
        && inner[3] > 0.0
        && inner[0] >= outer[0] - 1.0
        && inner[1] >= outer[1] - 1.0
        && (inner[0] + inner[2]) <= (outer[0] + outer[2]) + 1.0
        && (inner[1] + inner[3]) <= (outer[1] + outer[3]) + 1.0
}

fn element_visible_text(tree: &Value, key: &str) -> String {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    if let Some(t) = el.get("text").and_then(Value::as_str)
        && !t.is_empty()
    {
        return t.to_string();
    }
    if let Some(label) = el.get("label").and_then(Value::as_str)
        && !label.is_empty()
    {
        return label.to_string();
    }
    let outer = element_rect(tree, key);
    let mut parts = Vec::new();
    if let Some(elements) = tree.get("elements").and_then(Value::as_array) {
        for child in elements {
            let Some(t) = child.get("text").and_then(Value::as_str) else {
                continue;
            };
            if t.is_empty() {
                continue;
            }
            let Some(arr) = child.get("rect").and_then(Value::as_array) else {
                continue;
            };
            if arr.len() != 4 {
                continue;
            }
            let (Some(x), Some(y), Some(w), Some(h)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) else {
                continue;
            };
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            if cx >= outer[0] - 0.5
                && cx <= outer[0] + outer[2] + 0.5
                && cy >= outer[1] - 0.5
                && cy <= outer[1] + outer[3] + 0.5
            {
                parts.push(t);
            }
        }
    }
    parts.join(" ")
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

/// A capture's `--settle` wait counts as frame time, so a run that checks the frame budget goes
/// without it.
fn settle_flag() -> Option<&'static str> {
    (!should_enforce_120hz_frame_budget()).then_some("--settle")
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

fn read_verified_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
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

#[test]
fn adversarial_layer_firewall_layers_module_and_ui_isolation() {
    let root = repo_root();

    let layers_rs = fs::read_to_string(root.join("crates/zonda-ui/src/layers.rs"))
        .expect("read crates/zonda-ui/src/layers.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !layers_rs.contains(forbidden),
            "layers.rs must remain pure and Rune-free without referencing `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !layers_rs.contains(&forbidden),
            "layers.rs must not hardcode `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| !line.trim_start().starts_with("[dev-dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend directly on `{forbidden}`"
        );
    }

    for crate_name in ["zonda-doc", "zonda-proto"] {
        let cargo_toml =
            fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
                .expect("read Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "{crate_name}/Cargo.toml must have zero rune dependencies"
        );
    }
}

#[test]
fn layers_tree_model_stacking_order_hierarchy_collapse_and_tx_builders() {
    // 1. LayerNodeKind Fluent keys & deterministic lowercase element key helpers
    assert_eq!(LayerNodeKind::Image.badge_key(), "layers-kind-image");
    assert_eq!(LayerNodeKind::Text.badge_key(), "layers-kind-text");
    assert_eq!(LayerNodeKind::Image.label_key(), "layers-kind-image-label");
    assert_eq!(LayerNodeKind::Text.label_key(), "layers-kind-text-label");

    assert_eq!(layer_page_group_key("Page:1"), "layer-page-group-page-1");
    assert_eq!(
        layer_page_toggle_key("Page:1"),
        "btn-layer-page-toggle-page-1"
    );
    assert_eq!(layer_page_header_key("Page:1"), "layer-page-header-page-1");
    assert_eq!(
        layer_item_key("Page-1", "Layer_Top"),
        "layer-item-page-1-layer_top"
    );
    assert_eq!(
        layer_name_key("Page-1", "Layer_Top"),
        "layer-name-page-1-layer_top"
    );
    assert_eq!(
        layer_move_up_key("Page-1", "Layer_Top"),
        "btn-layer-move-up-page-1-layer_top"
    );
    assert_eq!(
        layer_move_down_key("Page-1", "Layer_Top"),
        "btn-layer-move-down-page-1-layer_top"
    );
    assert_eq!(
        layer_visibility_key("Page-1", "Layer_Top"),
        "btn-layer-visibility-page-1-layer_top"
    );
    assert_eq!(
        layer_lock_key("Page-1", "Layer_Top"),
        "btn-layer-lock-page-1-layer_top"
    );

    // 2. Empty project produces no active layer tree
    let empty_project =
        Project::new("Empty Layers", "2026-12-16T00:00:00Z").expect("new empty project");
    let mut panel_state = LayersPanelState::new();
    assert!(
        build_active_composition_layer_tree(
            &empty_project,
            None,
            None,
            None,
            None,
            &panel_state,
        )
        .is_none()
    );

    // 3. Static multi-page composition hierarchy & front-to-back stacking order
    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("project");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let (_, mut project) = create_layers_workspace_project(&proj_dir, &scratch_dir);

    let tree: ActiveCompositionLayerTree = build_active_composition_layer_tree(
        &project,
        Some("deliv-layers"),
        None,
        Some("page-1"),
        Some("layer-title"),
        &panel_state,
    )
    .expect("active static layer tree");
    assert_eq!(tree.composition_id, "comp-layers");
    assert_eq!(tree.composition_name, "Carousel Deck");
    assert_eq!(tree.total_layer_count, 4);

    let pages: Vec<LayerPageGroup> = match tree.hierarchy {
        CompositionLayerHierarchy::Static { pages } => pages,
        CompositionLayerHierarchy::Timed { .. } => panic!("expected static hierarchy"),
    };
    assert_eq!(pages.len(), 2);

    let p1 = &pages[0];
    assert_eq!(p1.composition_id, "comp-layers");
    assert_eq!(p1.page_id, "page-1");
    assert_eq!(p1.name, "Cover Slide");
    assert!(p1.is_active_page);
    assert!(!p1.is_collapsed);
    assert_eq!(p1.total_layer_count, 3);
    assert_eq!(p1.layers.len(), 3);
    assert_eq!(p1.visible_layers().len(), 3);

    // Front-to-back visual stacking order: layer-badge (doc 2) -> layer-title (doc 1) -> layer-bg (doc 0)
    let top: &LayerTreeEntry = &p1.layers[0];
    assert_eq!(top.composition_id, "comp-layers");
    assert_eq!(top.page_id, "page-1");
    assert_eq!(top.layer_id, "layer-badge");
    assert_eq!(top.name, "Corner Badge");
    assert_eq!(top.kind, LayerNodeKind::Image);
    assert!(top.visible);
    assert!(!top.locked);
    assert!(!top.is_selected);
    assert_eq!(top.doc_index, 2);
    assert_eq!(top.stacking_rank, 0);
    assert_eq!(top.depth, 1);
    assert!(!top.can_move_up, "frontmost layer cannot move up");
    assert!(top.can_move_down);

    let mid: &LayerTreeEntry = &p1.layers[1];
    assert_eq!(mid.layer_id, "layer-title");
    assert_eq!(mid.name, "Main Headline");
    assert_eq!(mid.kind, LayerNodeKind::Text);
    assert!(mid.is_selected);
    assert_eq!(mid.doc_index, 1);
    assert_eq!(mid.stacking_rank, 1);
    assert_eq!(mid.depth, 1);
    assert!(mid.can_move_up);
    assert!(mid.can_move_down);

    let bot: &LayerTreeEntry = &p1.layers[2];
    assert_eq!(bot.layer_id, "layer-bg");
    assert_eq!(bot.name, "Hero Backdrop");
    assert_eq!(bot.kind, LayerNodeKind::Image);
    assert!(!bot.is_selected);
    assert_eq!(bot.doc_index, 0);
    assert_eq!(bot.stacking_rank, 2);
    assert_eq!(bot.depth, 1);
    assert!(bot.can_move_up);
    assert!(!bot.can_move_down, "backmost layer cannot move down");

    let p2 = &pages[1];
    assert_eq!(p2.page_id, "page-2");
    assert!(!p2.is_active_page);
    assert_eq!(p2.total_layer_count, 1);
    assert_eq!(p2.layers[0].layer_id, "layer-card");
    assert_eq!(p2.layers[0].doc_index, 0);
    assert_eq!(p2.layers[0].stacking_rank, 0);
    assert_eq!(p2.layers[0].depth, 1);
    assert!(!p2.layers[0].can_move_up);
    assert!(!p2.layers[0].can_move_down);

    // 4. Page collapse/expand state + reconcile + reset
    assert!(!panel_state.is_collapsed("page-2"));
    assert!(panel_state.toggle_collapsed("page-2"));
    assert!(panel_state.is_collapsed("page-2"));
    panel_state.set_collapsed("stale-container", true);
    assert!(panel_state.is_collapsed("stale-container"));

    let collapsed_tree = build_active_composition_layer_tree(
        &project,
        Some("deliv-layers"),
        None,
        Some("page-1"),
        None,
        &panel_state,
    )
    .expect("tree with collapsed page-2");
    match &collapsed_tree.hierarchy {
        CompositionLayerHierarchy::Static { pages } => {
            assert!(pages[1].is_collapsed);
            assert_eq!(pages[1].total_layer_count, 1);
            assert_eq!(pages[1].layers.len(), 1);
            assert!(
                pages[1].visible_layers().is_empty(),
                "collapsed page must return empty visible_layers()"
            );
        }
        CompositionLayerHierarchy::Timed { .. } => panic!("expected static hierarchy"),
    }

    panel_state.reconcile_with_project(&project, Some("comp-layers"));
    assert!(
        panel_state.is_collapsed("page-2"),
        "reconcile must preserve collapsed state for existing page"
    );
    assert!(
        !panel_state.is_collapsed("stale-container"),
        "reconcile must prune stale collapsed container IDs"
    );
    panel_state.set_collapsed("page-2", false);
    assert!(!panel_state.is_collapsed("page-2"));
    panel_state.toggle_collapsed("page-1");
    panel_state.reset();
    assert!(!panel_state.is_collapsed("page-1"));

    // 5. Locked layer disables can_move_up/can_move_down and rejects reorder tx builders
    if let CompositionKind::Static { pages } = &mut project
        .compositions
        .get_mut("comp-layers")
        .expect("comp-layers")
        .body
    {
        pages[0].layers[1].locked = true;
    }
    let locked_tree = build_active_composition_layer_tree(
        &project,
        Some("deliv-layers"),
        None,
        Some("page-1"),
        None,
        &panel_state,
    )
    .expect("tree with locked layer");
    if let CompositionLayerHierarchy::Static { pages } = &locked_tree.hierarchy {
        let locked_mid = &pages[0].layers[1];
        assert_eq!(locked_mid.layer_id, "layer-title");
        assert!(locked_mid.locked);
        assert!(
            !locked_mid.can_move_up && !locked_mid.can_move_down,
            "locked layer must disable move up/down flags"
        );
    }

    assert_eq!(
        build_reorder_layer_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-title",
            LayerReorderDirection::Up,
            "Reorder locked".to_string(),
        ),
        Err(LayerTreeActionError::LayerLocked {
            layer_id: "layer-title".to_string(),
        })
    );
    assert_eq!(
        build_reorder_layer_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-title",
            LayerReorderDirection::Down,
            "Reorder locked".to_string(),
        ),
        Err(LayerTreeActionError::LayerLocked {
            layer_id: "layer-title".to_string(),
        })
    );
    assert_eq!(
        build_reorder_layer_to_index_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-title",
            0,
            "Reorder locked to index".to_string(),
        ),
        Err(LayerTreeActionError::LayerLocked {
            layer_id: "layer-title".to_string(),
        })
    );

    // 6. Valid visibility, lock, and reorder transaction builders
    let vis_tx = build_toggle_layer_visibility_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-badge",
        "Toggle visibility".to_string(),
    )
    .expect("build toggle visibility tx");
    assert_eq!(
        vis_tx.commands,
        vec![ProtoCommand::SetLayerVisibility {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-badge".to_string(),
            visible: false,
        }]
    );

    // Visibility toggle also succeeds on locked layers (matching zonda-engine)
    let locked_vis_tx = build_toggle_layer_visibility_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-title",
        "Toggle locked visibility".to_string(),
    )
    .expect("visibility toggle allowed on locked layer");
    assert_eq!(
        locked_vis_tx.commands,
        vec![ProtoCommand::SetLayerVisibility {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            visible: false,
        }]
    );

    let unlock_tx = build_toggle_layer_lock_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-title",
        "Unlock layer".to_string(),
    )
    .expect("build unlock tx");
    assert_eq!(
        unlock_tx.commands,
        vec![ProtoCommand::SetLayerLock {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            locked: false,
        }]
    );

    let lock_tx = build_toggle_layer_lock_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-bg",
        "Lock layer".to_string(),
    )
    .expect("build lock tx");
    assert_eq!(
        lock_tx.commands,
        vec![ProtoCommand::SetLayerLock {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-bg".to_string(),
            locked: true,
        }]
    );

    let move_up_tx = build_reorder_layer_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-bg",
        LayerReorderDirection::Up,
        "Move up".to_string(),
    )
    .expect("move bottom layer up");
    assert_eq!(
        move_up_tx.commands,
        vec![ProtoCommand::ReorderLayer {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-bg".to_string(),
            to_index: 1,
        }]
    );

    let move_down_tx = build_reorder_layer_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-badge",
        LayerReorderDirection::Down,
        "Move down".to_string(),
    )
    .expect("move top layer down");
    assert_eq!(
        move_down_tx.commands,
        vec![ProtoCommand::ReorderLayer {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-badge".to_string(),
            to_index: 1,
        }]
    );

    let move_to_top_tx = build_reorder_layer_to_index_transaction(
        &project,
        "comp-layers",
        "page-1",
        "layer-bg",
        2,
        "Move to top".to_string(),
    )
    .expect("move bottom layer directly to top");
    assert_eq!(
        move_to_top_tx.commands,
        vec![ProtoCommand::ReorderLayer {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-bg".to_string(),
            to_index: 2,
        }]
    );

    // 7. Boundary and missing-target adversarial rejections
    assert_eq!(
        build_reorder_layer_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-badge",
            LayerReorderDirection::Up,
            "OOB up".to_string(),
        ),
        Err(LayerTreeActionError::ReorderOutOfBounds {
            layer_id: "layer-badge".to_string(),
            direction: LayerReorderDirection::Up,
        })
    );
    assert_eq!(
        build_reorder_layer_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-bg",
            LayerReorderDirection::Down,
            "OOB down".to_string(),
        ),
        Err(LayerTreeActionError::ReorderOutOfBounds {
            layer_id: "layer-bg".to_string(),
            direction: LayerReorderDirection::Down,
        })
    );
    assert!(matches!(
        build_reorder_layer_to_index_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-bg",
            0,
            "Same index".to_string(),
        ),
        Err(LayerTreeActionError::ReorderOutOfBounds { ref layer_id, .. }) if layer_id == "layer-bg"
    ));
    assert!(matches!(
        build_reorder_layer_to_index_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-bg",
            99,
            "Past end".to_string(),
        ),
        Err(LayerTreeActionError::ReorderOutOfBounds { ref layer_id, .. }) if layer_id == "layer-bg"
    ));

    assert_eq!(
        build_toggle_layer_visibility_transaction(
            &project,
            "comp-missing",
            "page-1",
            "layer-bg",
            "Toggle".to_string(),
        ),
        Err(LayerTreeActionError::CompositionNotFound {
            id: "comp-missing".to_string(),
        })
    );
    assert_eq!(
        build_toggle_layer_visibility_transaction(
            &project,
            "comp-layers",
            "page-missing",
            "layer-bg",
            "Toggle".to_string(),
        ),
        Err(LayerTreeActionError::PageNotFound {
            composition_id: "comp-layers".to_string(),
            page_id: "page-missing".to_string(),
        })
    );
    assert_eq!(
        build_toggle_layer_lock_transaction(
            &project,
            "comp-layers",
            "page-1",
            "layer-missing",
            "Lock".to_string(),
        ),
        Err(LayerTreeActionError::LayerNotFound {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-missing".to_string(),
        })
    );

    // 8. Timed Composition track -> clip hierarchy and non-static rejection
    let duration = Ticks::from_seconds(3).expect("3s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Reel Master".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    frame_rate: FrameRate::FPS_30,
                    duration,
                    background: ColorRgba::from_u8(16, 18, 22, 255),
                    tracks: vec![
                        Track {
                            id: "track-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "Hero Cut".to_string(),
                                media_id: "media-bg".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration,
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
                            }],
                        },
                        Track {
                            id: "track-c1".to_string(),
                            name: "Captions".to_string(),
                            kind: TrackKind::Caption,
                            visible: true,
                            clips: Vec::new(),
                        },
                    ],
                },
            },
        },
    );

    let timed_tree = build_active_composition_layer_tree(
        &project,
        None,
        Some("comp-timed"),
        None,
        Some("clip-v1"),
        &panel_state,
    )
    .expect("timed hierarchy tree");
    assert_eq!(timed_tree.composition_id, "comp-timed");
    assert_eq!(timed_tree.total_layer_count, 1);
    let tracks: Vec<TimedTrackGroup> = match timed_tree.hierarchy {
        CompositionLayerHierarchy::Timed { tracks } => tracks,
        CompositionLayerHierarchy::Static { .. } => panic!("expected timed hierarchy"),
    };
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].track_id, "track-v1");
    assert_eq!(tracks[0].name, "Video 1");
    assert_eq!(tracks[0].kind, TrackKind::Video);
    assert!(tracks[0].visible);
    assert!(!tracks[0].is_collapsed);
    assert_eq!(tracks[0].clips.len(), 1);
    let clip_node: &TimedClipNode = &tracks[0].clips[0];
    assert_eq!(clip_node.track_id, "track-v1");
    assert_eq!(clip_node.clip_id, "clip-v1");
    assert_eq!(clip_node.name, "Hero Cut");
    assert!(clip_node.is_selected);
    assert_eq!(clip_node.depth, 1);

    assert_eq!(
        build_toggle_layer_visibility_transaction(
            &project,
            "comp-timed",
            "track-v1",
            "clip-v1",
            "Toggle on timed".to_string(),
        ),
        Err(LayerTreeActionError::CompositionNotStatic {
            id: "comp-timed".to_string(),
        })
    );

    // 9. CanvasManipulationState::select_layer synchronization with lock & visibility
    if let CompositionKind::Static { pages } = &mut project
        .compositions
        .get_mut("comp-layers")
        .expect("comp-layers")
        .body
    {
        pages[0].layers[2].visible = false; // layer-badge hidden
        // layer-title is still locked (true), layer-bg is visible & unlocked
    }
    let page1 = match &project.compositions["comp-layers"].body {
        CompositionKind::Static { pages } => &pages[0],
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    let mut manip = CanvasManipulationState::new();
    assert!(
        manip.select_layer(page1, "layer-bg"),
        "select_layer must succeed for visible, unlocked layer"
    );
    assert_eq!(manip.selected_layer_id(), Some("layer-bg"));

    assert!(
        !manip.select_layer(page1, "layer-title"),
        "select_layer must reject locked layer and clear selection"
    );
    assert_eq!(manip.selected_layer_id(), None);

    assert!(manip.select_layer(page1, "layer-bg"));
    assert!(
        !manip.select_layer(page1, "layer-badge"),
        "select_layer must reject hidden layer and clear selection"
    );
    assert_eq!(manip.selected_layer_id(), None);

    assert!(manip.select_layer(page1, "layer-bg"));
    assert!(
        !manip.select_layer(page1, "layer-does-not-exist"),
        "select_layer must reject missing layer and clear selection"
    );
    assert_eq!(manip.selected_layer_id(), None);
}

#[test]
fn fluent_layers_sidebar_keys_localized_in_en_es_and_bcp47_fallback() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let plain_keys = [
        "resource-section-layers",
        "layers-kind-image",
        "layers-kind-text",
        "layers-kind-image-label",
        "layers-kind-text-label",
        "layers-empty-no-composition",
        "layers-empty-page",
        "layers-empty-timed",
        "layers-timed-readonly-hint",
        "layers-visibility-show",
        "layers-visibility-hide",
        "layers-lock-lock",
        "layers-lock-unlock",
        "layers-move-up-label",
        "layers-move-down-label",
        "layers-locked-badge",
        "layers-hidden-badge",
        "layers-tx-toggle-visibility",
        "layers-tx-toggle-lock",
        "layers-tx-reorder",
    ];

    let mut en_vals = Vec::new();
    for key in plain_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing English translation for Fluent key `{key}`"
        );
        assert!(
            !val.contains('\u{2068}') && !val.contains('\u{2069}'),
            "Fluent key `{key}` must not contain bidi isolate characters"
        );
        en_vals.push((key, val));
    }

    let mut count_args = FluentArgs::new();
    count_args.set("count", 3_i64);
    let en_count = catalog.lookup_args("layers-page-count", &count_args);
    assert!(en_count.contains('3') && en_count != "layers-page-count");

    let mut name_args = FluentArgs::new();
    name_args.set("name", "Corner Badge");
    let parameterized_name_keys = [
        "layers-page-collapse-tooltip",
        "layers-page-expand-tooltip",
        "layers-visibility-show-tooltip",
        "layers-visibility-hide-tooltip",
        "layers-lock-lock-tooltip",
        "layers-lock-unlock-tooltip",
        "layers-move-up-tooltip",
        "layers-move-down-tooltip",
    ];
    let mut en_param_vals = Vec::new();
    for key in parameterized_name_keys {
        let val = catalog.lookup_args(key, &name_args);
        assert!(
            val.contains("Corner Badge") && val != key,
            "missing English parameterized translation for `{key}`, got `{val}`"
        );
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_param_vals.push((key, val));
    }

    let sample_errors = [
        (
            LayerTreeActionError::CompositionNotFound {
                id: "comp-x".to_string(),
            },
            "comp-x",
        ),
        (
            LayerTreeActionError::CompositionNotStatic {
                id: "comp-timed".to_string(),
            },
            "comp-timed",
        ),
        (
            LayerTreeActionError::PageNotFound {
                composition_id: "comp-1".to_string(),
                page_id: "page-9".to_string(),
            },
            "page-9",
        ),
        (
            LayerTreeActionError::LayerNotFound {
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-missing".to_string(),
            },
            "layer-missing",
        ),
        (
            LayerTreeActionError::LayerLocked {
                layer_id: "layer-title".to_string(),
            },
            "layer-title",
        ),
        (
            LayerTreeActionError::ReorderOutOfBounds {
                layer_id: "layer-badge".to_string(),
                direction: LayerReorderDirection::Up,
            },
            "layer-badge",
        ),
        (
            LayerTreeActionError::Protocol {
                reason: "invalid label".to_string(),
            },
            "invalid label",
        ),
    ];

    let mut en_err_vals = Vec::new();
    for (err, expected_fragment) in &sample_errors {
        let msg = localize_layer_tree_action_error(&catalog, err);
        assert!(
            !msg.is_empty() && !msg.starts_with("layers-err-") && msg.contains(expected_fragment),
            "EN localized error `{msg}` must be translated and include `{expected_fragment}`"
        );
        assert!(!msg.contains('\u{2068}') && !msg.contains('\u{2069}'));
        en_err_vals.push(msg);
    }

    // Switch to Spanish (`es`) and verify distinct localized strings for every key & error
    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in &en_vals {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != *key,
            "missing Spanish translation for Fluent key `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, &es_val,
            "Fluent key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }

    let es_count = catalog.lookup_args("layers-page-count", &count_args);
    assert!(es_count.contains('3') && es_count != en_count);

    for (key, en_val) in &en_param_vals {
        let es_val = catalog.lookup_args(key, &name_args);
        assert!(
            es_val.contains("Corner Badge") && es_val != *key,
            "missing Spanish parameterized translation for `{key}`, got `{es_val}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, &es_val,
            "parameterized Fluent key `{key}` must localize between en and es"
        );
    }

    for ((err, expected_fragment), en_msg) in sample_errors.iter().zip(&en_err_vals) {
        let es_msg = localize_layer_tree_action_error(&catalog, err);
        assert!(
            !es_msg.is_empty()
                && !es_msg.starts_with("layers-err-")
                && es_msg.contains(expected_fragment),
            "ES localized error `{es_msg}` must be translated and include `{expected_fragment}`"
        );
        assert!(!es_msg.contains('\u{2068}') && !es_msg.contains('\u{2069}'));
        assert_ne!(
            en_msg, &es_msg,
            "error `{err:?}` must localize between en and es"
        );
    }

    // Generic BCP-47 fallback: regional Spanish -> es; unsupported locale -> en
    assert_eq!(catalog.set_locale("es-419").expect("set es-419"), "es");
    assert_eq!(
        catalog.lookup("layers-tx-reorder"),
        catalog.lookup_for("es", "layers-tx-reorder", None)
    );
    assert_eq!(catalog.set_locale("fr-FR").expect("set fr-FR"), "en");
    assert_eq!(
        catalog.lookup("layers-tx-reorder"),
        en_vals
            .iter()
            .find(|(k, _)| *k == "layers-tx-reorder")
            .expect("en val")
            .1
    );
}

#[tokio::test]
async fn daemon_ws_mirror_layers_reorder_visibility_lock_and_undo_redo() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("LayersDaemonSync");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = create_layers_workspace_project(&project_dir, &scratch_dir);

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let opened = conn
        .open_project(&canonical_proj, Some(&config_dir))
        .await
        .expect("open project via zondad");
    assert_eq!(opened.revision, 0);

    let mut mirror = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline read-only mirror");
    assert_eq!(mirror.revision(), 0);

    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect authenticated ws");
    let hello = ws
        .next_event()
        .await
        .expect("ws open")
        .expect("hello frame");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    let (bridge, initial_ev) = DaemonBridge::start(
        paths.clone(),
        Some(canonical_proj.clone()),
        Duration::from_secs(5),
    );
    assert!(matches!(
        initial_ev,
        Some(BridgeEvent::Connected { ws_live: true, .. })
    ));
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);
    bridge.set_waker(Arc::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    // Step 1: Toggle visibility of `layer-badge` -> false (rev 0 -> 1)
    let vis_tx = build_toggle_layer_visibility_transaction(
        mirror.project(),
        "comp-layers",
        "page-1",
        "layer-badge",
        "Toggle layer visibility".to_string(),
    )
    .expect("build visibility tx");
    let r1 = conn
        .dispatch_tx(&canonical_proj, &vis_tx)
        .await
        .expect("dispatch visibility tx");
    assert_eq!(r1.revision, 1);
    assert!(r1.diff.ops.iter().any(|op| matches!(
        op,
        DiffOp::LayerVisibilityChanged {
            layer_id,
            old_visible: true,
            new_visible: false,
            ..
        } if layer_id == "layer-badge"
    )));
    let ws1 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws1 timeout")
        .expect("ws active")
        .expect("decode ws1");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws1)
            .await
            .expect("reconcile vis diff"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert!(!find_layer(mirror.project(), "comp-layers", "page-1", "layer-badge").visible);

    // Wait for DaemonBridge live WS sync + waker notification
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut bridge_synced = false;
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced { mirror: m, .. } = ev
                && m.revision() >= 1
            {
                bridge_synced = true;
            }
        }
        if bridge_synced && wake_count.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        bridge_synced && wake_count.load(Ordering::SeqCst) > 0,
        "live WS diff must wake DaemonBridge UI immediately"
    );

    // Step 2: Lock `layer-title` -> true (rev 1 -> 2)
    let lock_tx = build_toggle_layer_lock_transaction(
        mirror.project(),
        "comp-layers",
        "page-1",
        "layer-title",
        "Toggle layer lock".to_string(),
    )
    .expect("build lock tx");
    let r2 = conn
        .dispatch_tx(&canonical_proj, &lock_tx)
        .await
        .expect("dispatch lock tx");
    assert_eq!(r2.revision, 2);
    assert!(r2.diff.ops.iter().any(|op| matches!(
        op,
        DiffOp::LayerLockChanged {
            layer_id,
            old_locked: false,
            new_locked: true,
            ..
        } if layer_id == "layer-title"
    )));
    let ws2 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws2 timeout")
        .expect("ws active")
        .expect("decode ws2");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws2)
            .await
            .expect("reconcile lock diff"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert!(find_layer(mirror.project(), "comp-layers", "page-1", "layer-title").locked);

    // Adversarial: Raw ReorderLayer targeting locked `layer-title` must be rejected with zero mutation
    let raw_locked_reorder = Transaction::single(
        "Adversarial locked reorder",
        ProtoCommand::ReorderLayer {
            composition_id: "comp-layers".to_string(),
            page_id: "page-1".to_string(),
            layer_id: "layer-title".to_string(),
            to_index: 2,
        },
    )
    .expect("syntactically valid reorder tx");
    assert!(
        conn.dispatch_tx(&canonical_proj, &raw_locked_reorder)
            .await
            .is_err(),
        "zondad must reject ReorderLayer targeting a locked Layer"
    );
    let snap_after_reject = conn
        .snapshot(&canonical_proj)
        .await
        .expect("snapshot after rejected reorder");
    assert_eq!(snap_after_reject.revision, 2);
    assert_eq!(
        page_layer_ids(&snap_after_reject.project, "comp-layers", "page-1"),
        vec!["layer-bg", "layer-title", "layer-badge"]
    );

    // Step 3: Reorder unlocked `layer-bg` UP (doc_index 0 -> 1, rev 2 -> 3)
    let reorder1_tx = build_reorder_layer_transaction(
        mirror.project(),
        "comp-layers",
        "page-1",
        "layer-bg",
        LayerReorderDirection::Up,
        "Reorder layer".to_string(),
    )
    .expect("build reorder up tx");
    let r3 = conn
        .dispatch_tx(&canonical_proj, &reorder1_tx)
        .await
        .expect("dispatch reorder up tx");
    assert_eq!(r3.revision, 3);
    assert!(r3.diff.ops.iter().any(|op| matches!(
        op,
        DiffOp::LayerReordered {
            layer_id,
            from_index: 0,
            to_index: 1,
            ..
        } if layer_id == "layer-bg"
    )));
    let ws3 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws3 timeout")
        .expect("ws active")
        .expect("decode ws3");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws3)
            .await
            .expect("reconcile reorder diff"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert_eq!(
        page_layer_ids(mirror.project(), "comp-layers", "page-1"),
        vec!["layer-title", "layer-bg", "layer-badge"]
    );

    let panel_state = LayersPanelState::new();
    let tree_rev3 = build_active_composition_layer_tree(
        mirror.project(),
        Some("deliv-layers"),
        None,
        Some("page-1"),
        None,
        &panel_state,
    )
    .expect("tree at rev 3");
    if let CompositionLayerHierarchy::Static { pages } = &tree_rev3.hierarchy {
        let visual_order: Vec<&str> = pages[0]
            .layers
            .iter()
            .map(|l| l.layer_id.as_str())
            .collect();
        assert_eq!(visual_order, vec!["layer-badge", "layer-bg", "layer-title"]);
    }

    // Step 4: Unlock `layer-title` -> false (rev 3 -> 4)
    let unlock_tx = build_toggle_layer_lock_transaction(
        mirror.project(),
        "comp-layers",
        "page-1",
        "layer-title",
        "Toggle layer lock".to_string(),
    )
    .expect("build unlock tx");
    let r4 = conn
        .dispatch_tx(&canonical_proj, &unlock_tx)
        .await
        .expect("dispatch unlock tx");
    assert_eq!(r4.revision, 4);
    let ws4 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws4 timeout")
        .expect("ws active")
        .expect("decode ws4");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws4)
            .await
            .expect("reconcile unlock diff"),
        Some(MirrorSyncOutcome::Applied { revision: 4 })
    );
    assert!(!find_layer(mirror.project(), "comp-layers", "page-1", "layer-title").locked);

    // Step 5: Reorder unlocked `layer-title` directly to top (doc_index 0 -> 2, rev 4 -> 5)
    let reorder2_tx = build_reorder_layer_to_index_transaction(
        mirror.project(),
        "comp-layers",
        "page-1",
        "layer-title",
        2,
        "Reorder layer to top".to_string(),
    )
    .expect("build reorder to top tx");
    let r5 = conn
        .dispatch_tx(&canonical_proj, &reorder2_tx)
        .await
        .expect("dispatch reorder to top tx");
    assert_eq!(r5.revision, 5);
    let ws5 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws5 timeout")
        .expect("ws active")
        .expect("decode ws5");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws5)
            .await
            .expect("reconcile reorder2 diff"),
        Some(MirrorSyncOutcome::Applied { revision: 5 })
    );
    assert_eq!(
        page_layer_ids(mirror.project(), "comp-layers", "page-1"),
        vec!["layer-bg", "layer-badge", "layer-title"]
    );

    // --- Step-by-step Undo all 5 edits (rev 5 -> 10) ---
    let expected_undo_states: [(u64, [&str; 3], bool, bool); 5] = [
        // Undo Step 5 (reorder layer-title back to 0)
        (6, ["layer-title", "layer-bg", "layer-badge"], false, false),
        // Undo Step 4 (re-lock layer-title)
        (7, ["layer-title", "layer-bg", "layer-badge"], false, true),
        // Undo Step 3 (reorder layer-bg back to 0)
        (8, ["layer-bg", "layer-title", "layer-badge"], false, true),
        // Undo Step 2 (unlock layer-title)
        (9, ["layer-bg", "layer-title", "layer-badge"], false, false),
        // Undo Step 1 (restore layer-badge visibility)
        (10, ["layer-bg", "layer-title", "layer-badge"], true, false),
    ];

    for (expected_rev, expected_order, expected_badge_vis, expected_title_locked) in
        expected_undo_states
    {
        let u = conn.undo(&canonical_proj).await.expect("undo step");
        assert_eq!(u.revision, expected_rev);
        let ws_u = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
            .await
            .expect("ws undo timeout")
            .expect("ws active")
            .expect("decode ws undo");
        assert_eq!(
            mirror
                .reconcile_ws_event_detailed(&conn, &ws_u)
                .await
                .expect("reconcile undo"),
            Some(MirrorSyncOutcome::Applied {
                revision: expected_rev
            })
        );
        assert_eq!(
            page_layer_ids(mirror.project(), "comp-layers", "page-1"),
            expected_order
        );
        assert_eq!(
            find_layer(mirror.project(), "comp-layers", "page-1", "layer-badge").visible,
            expected_badge_vis
        );
        assert_eq!(
            find_layer(mirror.project(), "comp-layers", "page-1", "layer-title").locked,
            expected_title_locked
        );
    }

    // Verify persisted zonda.json after full Undo matches live mirror
    let (_, mut persisted_after_undo) =
        load_project_dir(&canonical_proj).expect("reload zonda.json after undo");
    persisted_after_undo.updated_at = mirror.project().updated_at.clone();
    assert_eq!(persisted_after_undo, *mirror.project());

    // --- Step-by-step Redo all 5 edits (rev 10 -> 15) ---
    let expected_redo_states: [(u64, [&str; 3], bool, bool); 5] = [
        // Redo Step 1 (hide layer-badge)
        (11, ["layer-bg", "layer-title", "layer-badge"], false, false),
        // Redo Step 2 (lock layer-title)
        (12, ["layer-bg", "layer-title", "layer-badge"], false, true),
        // Redo Step 3 (move layer-bg up)
        (13, ["layer-title", "layer-bg", "layer-badge"], false, true),
        // Redo Step 4 (unlock layer-title)
        (14, ["layer-title", "layer-bg", "layer-badge"], false, false),
        // Redo Step 5 (move layer-title to top)
        (15, ["layer-bg", "layer-badge", "layer-title"], false, false),
    ];

    for (expected_rev, expected_order, expected_badge_vis, expected_title_locked) in
        expected_redo_states
    {
        let r = conn.redo(&canonical_proj).await.expect("redo step");
        assert_eq!(r.revision, expected_rev);
        let ws_r = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
            .await
            .expect("ws redo timeout")
            .expect("ws active")
            .expect("decode ws redo");
        assert_eq!(
            mirror
                .reconcile_ws_event_detailed(&conn, &ws_r)
                .await
                .expect("reconcile redo"),
            Some(MirrorSyncOutcome::Applied {
                revision: expected_rev
            })
        );
        assert_eq!(
            page_layer_ids(mirror.project(), "comp-layers", "page-1"),
            expected_order
        );
        assert_eq!(
            find_layer(mirror.project(), "comp-layers", "page-1", "layer-badge").visible,
            expected_badge_vis
        );
        assert_eq!(
            find_layer(mirror.project(), "comp-layers", "page-1", "layer-title").locked,
            expected_title_locked
        );
    }

    // Verify persisted zonda.json after full Redo matches live mirror
    let (_, mut persisted_after_redo) =
        load_project_dir(&canonical_proj).expect("reload zonda.json after redo");
    persisted_after_redo.updated_at = mirror.project().updated_at.clone();
    assert_eq!(persisted_after_redo, *mirror.project());

    let _ = ws.close().await;
    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_rune_layers_tree_toggles_reorder_undo_redo_and_goldens() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("LayersStudio");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = create_layers_workspace_project(&project_dir, &scratch_dir);

    let open_layers_script = tmp.path().join("u3b_open_layers.json");
    fs::write(
        &open_layers_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02}
        ]"#,
    )
    .expect("write open layers script");

    // --- Run 1: EN initial expanded hierarchical Layers tree ---
    let en_snap = tmp.path().join("u3b_layers_tree_en.png");
    let en_tree_path = tmp.path().join("u3b_layers_tree_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_layers_script.to_str().expect("open script"),
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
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
            "--deliverable",
            "deliv-layers",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui layers en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui layers en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_verified_tree(&en_tree_path);
    for expected_key in [
        "pane-slot-resources",
        "resource-slot-layers",
        "layers-sidebar-panel",
        "layers-composition-header",
        "layers-tree-list",
        "layer-page-group-page-1",
        "btn-layer-page-toggle-page-1",
        "layer-page-header-page-1",
        "layer-item-page-1-layer-badge",
        "layer-name-page-1-layer-badge",
        "btn-layer-move-up-page-1-layer-badge",
        "btn-layer-move-down-page-1-layer-badge",
        "btn-layer-visibility-page-1-layer-badge",
        "btn-layer-lock-page-1-layer-badge",
        "layer-item-page-1-layer-title",
        "layer-name-page-1-layer-title",
        "btn-layer-move-up-page-1-layer-title",
        "btn-layer-move-down-page-1-layer-title",
        "btn-layer-visibility-page-1-layer-title",
        "btn-layer-lock-page-1-layer-title",
        "layer-item-page-1-layer-bg",
        "layer-name-page-1-layer-bg",
        "btn-layer-move-up-page-1-layer-bg",
        "btn-layer-move-down-page-1-layer-bg",
        "btn-layer-visibility-page-1-layer-bg",
        "btn-layer-lock-page-1-layer-bg",
        "layer-page-group-page-2",
        "btn-layer-page-toggle-page-2",
        "layer-page-header-page-2",
        "layer-item-page-2-layer-card",
        "layer-name-page-2-layer-card",
    ] {
        assert!(
            find_element(&en_tree, expected_key).is_some(),
            "expected key `{expected_key}` in EN Layers sidebar tree"
        );
    }
    assert!(
        find_element(&en_tree, "layers-empty-state").is_none(),
        "empty state must not render when active composition has layers"
    );

    let resources_rect = element_rect(&en_tree, "pane-slot-resources");
    assert!(rect_contains(
        resources_rect,
        element_rect(&en_tree, "layers-sidebar-panel")
    ));

    // Verify hierarchical front-to-back stacking order by vertical `y` coordinates
    let p1_header_y = element_rect(&en_tree, "layer-page-header-page-1")[1];
    let badge_y = element_rect(&en_tree, "layer-item-page-1-layer-badge")[1];
    let title_y = element_rect(&en_tree, "layer-item-page-1-layer-title")[1];
    let bg_y = element_rect(&en_tree, "layer-item-page-1-layer-bg")[1];
    let p2_header_y = element_rect(&en_tree, "layer-page-header-page-2")[1];
    let card_y = element_rect(&en_tree, "layer-item-page-2-layer-card")[1];
    assert!(
        p1_header_y < badge_y
            && badge_y < title_y
            && title_y < bg_y
            && bg_y < p2_header_y
            && p2_header_y < card_y,
        "Layers tree must render front-to-back stacking order under page headers: p1={p1_header_y}, badge={badge_y}, title={title_y}, bg={bg_y}, p2={p2_header_y}, card={card_y}"
    );
    assert_eq!(
        element_visible_text(&en_tree, "layer-name-page-1-layer-badge"),
        "Corner Badge"
    );
    assert_eq!(
        element_visible_text(&en_tree, "layer-name-page-1-layer-title"),
        "Main Headline"
    );
    assert_eq!(
        element_visible_text(&en_tree, "layer-name-page-1-layer-bg"),
        "Hero Backdrop"
    );
    assert_eq!(
        element_visible_text(&en_tree, "layer-name-page-2-layer-card"),
        "Feature Card"
    );
    let en_img = image::open(&en_snap).expect("open en snap");

    // --- Run 2: ES localized hierarchical Layers tree ---
    let es_snap = tmp.path().join("u3b_layers_tree_es.png");
    let es_tree_path = tmp.path().join("u3b_layers_tree_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_layers_script.to_str().expect("open script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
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
            "--deliverable",
            "deliv-layers",
            "--layout",
            "chat-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui layers es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui layers es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_verified_tree(&es_tree_path);
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    let mut catalog_es = I18nCatalog::bundled().expect("bundled catalog");
    catalog_es.set_locale("es").expect("set es");
    for key in [
        "resource-section-layers",
        "layers-kind-image",
        "layers-kind-text",
    ] {
        let localized = catalog_es.lookup(key);
        assert!(
            es_texts.iter().any(|t| t.contains(&localized)),
            "ES Layers tree must contain localized `{key}` (`{localized}`), got: {es_texts:?}"
        );
    }
    assert!(
        element_rect(&es_tree, "layer-item-page-1-layer-badge")[1]
            < element_rect(&es_tree, "layer-item-page-1-layer-title")[1]
            && element_rect(&es_tree, "layer-item-page-1-layer-title")[1]
                < element_rect(&es_tree, "layer-item-page-1-layer-bg")[1]
    );
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Run 3: Collapse/Expand -> Select -> Visibility -> Lock -> Locked Reorder Reject -> Reorder Unlocked ---
    let ops_script = tmp.path().join("u3b_layers_ops_script.json");
    fs::write(
        &ops_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "btn-layer-page-toggle-page-2", "hold": 0.02},
            {"t": 0.30, "type": "tap", "key": "btn-layer-page-toggle-page-2", "hold": 0.02},
            {"t": 0.38, "type": "tap", "key": "layer-item-page-1-layer-title", "hold": 0.02},
            {"t": 0.50, "type": "tap", "key": "btn-layer-visibility-page-1-layer-badge", "hold": 0.02},
            {"t": 0.64, "type": "tap", "key": "btn-layer-lock-page-1-layer-title", "hold": 0.02},
            {"t": 0.78, "type": "tap", "key": "btn-layer-move-up-page-1-layer-title", "hold": 0.02},
            {"t": 0.90, "type": "tap", "key": "btn-layer-move-up-page-1-layer-bg", "hold": 0.02}
        ]"#,
    )
    .expect("write u3b ops script");

    let ops_snap = tmp.path().join("u3b_layers_tree_after_ops_en.png");
    let ops_tree_base = tmp.path().join("u3b_layers_ops_tree.json");
    let ops_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            ops_script.to_str().expect("ops script"),
            "--snap",
            ops_snap.to_str().expect("ops snap"),
            "--tree",
            ops_tree_base.to_str().expect("ops tree"),
            "--tree-at",
            "0.25,0.45,0.73",
            "--fps",
            "120",
            "--at",
            "1.08",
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
            "--deliverable",
            "deliv-layers",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui layers ops script");
    let ops_stderr = String::from_utf8_lossy(&ops_out.stderr);
    assert!(
        ops_out.status.success(),
        "zonda-ui layers ops script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ops_out.stdout),
        ops_stderr
    );

    let step0_collapsed = read_verified_tree(&tmp.path().join("u3b_layers_ops_tree.0.json"));
    let step1_selected = read_verified_tree(&tmp.path().join("u3b_layers_ops_tree.1.json"));
    let step2_locked = read_verified_tree(&tmp.path().join("u3b_layers_ops_tree.2.json"));
    let step3_after_ops = read_verified_tree(&ops_tree_base);

    // Step 0: Collapsing Page 2 hides its child layer while keeping its page header
    assert!(find_element(&step0_collapsed, "layer-page-header-page-2").is_some());
    assert!(
        find_element(&step0_collapsed, "layer-item-page-2-layer-card").is_none(),
        "collapsing page-2 must hide its child layer rows"
    );

    // Step 1: Re-expanding Page 2 restores child layer; tapping layer-title syncs canvas selection overlay
    assert!(find_element(&step1_selected, "layer-item-page-2-layer-card").is_some());
    assert_eq!(
        find_element(&step1_selected, "layer-item-page-1-layer-title")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "selecting layer-title in sidebar must mark it selected"
    );
    assert!(
        find_element(&step1_selected, "canvas-selection-bounds").is_some(),
        "selecting visible unlocked layer in sidebar must sync canvas selection overlay"
    );

    // Step 2: Locking the selected layer clears canvas selection overlay
    assert!(
        find_element(&step2_locked, "canvas-selection-bounds").is_none(),
        "locking the selected layer must clear canvas selection overlay"
    );

    // Step 3: Reordering unlocked `layer-bg` UP moved it visually above locked `layer-title`
    let after_badge_y = element_rect(&step3_after_ops, "layer-item-page-1-layer-badge")[1];
    let after_bg_y = element_rect(&step3_after_ops, "layer-item-page-1-layer-bg")[1];
    let after_title_y = element_rect(&step3_after_ops, "layer-item-page-1-layer-title")[1];
    assert!(
        after_badge_y < after_bg_y && after_bg_y < after_title_y,
        "after moving layer-bg up, visual stacking order must be badge < bg < title (got badge={after_badge_y}, bg={after_bg_y}, title={after_title_y})"
    );
    let ops_img = image::open(&ops_snap).expect("open ops snap");

    // Verify zonda.json & zondad state after Run 3 (locked reorder attempt must have committed 0 Txs!)
    let (_, persisted_ops) = load_project_dir(&canonical_proj).expect("reload zonda.json ops");
    assert_eq!(
        page_layer_ids(&persisted_ops, "comp-layers", "page-1"),
        vec!["layer-title", "layer-bg", "layer-badge"]
    );
    assert!(!find_layer(&persisted_ops, "comp-layers", "page-1", "layer-badge").visible);
    assert!(find_layer(&persisted_ops, "comp-layers", "page-1", "layer-title").locked);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for daemon checks");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after ops");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 3,
            "expected exactly 3 committed transactions (visibility, lock, reorder); locked reorder must be rejected"
        );
        assert!(snap.can_undo);
    });

    // --- Run 4a: Scripted Keyboard Undo (3x Mod+Z) reverts reorder, lock, and visibility ---
    let undo_script = tmp.path().join("u3b_layers_undo_script.json");
    fs::write(
        &undo_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.20, "type": "key", "name": "z", "cmd": true},
            {"t": 0.36, "type": "key", "name": "z", "cmd": true},
            {"t": 0.52, "type": "key", "name": "z", "cmd": true}
        ]"#,
    )
    .expect("write undo script");
    let undo_tree_path = tmp.path().join("u3b_layers_undone.json");
    let undo_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            undo_script.to_str().expect("undo script"),
            "--tree",
            undo_tree_path.to_str().expect("undo tree"),
            "--fps",
            "120",
            "--at",
            "0.72",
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
            "--deliverable",
            "deliv-layers",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui layers undo script");
    let undo_stderr = String::from_utf8_lossy(&undo_out.stderr);
    assert!(
        undo_out.status.success(),
        "zonda-ui layers undo script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&undo_out.stdout),
        undo_stderr
    );

    let undo_tree = read_verified_tree(&undo_tree_path);
    assert!(
        element_rect(&undo_tree, "layer-item-page-1-layer-badge")[1]
            < element_rect(&undo_tree, "layer-item-page-1-layer-title")[1]
            && element_rect(&undo_tree, "layer-item-page-1-layer-title")[1]
                < element_rect(&undo_tree, "layer-item-page-1-layer-bg")[1],
        "Undo must restore original visual stacking order badge < title < bg"
    );

    let (_, persisted_undo) = load_project_dir(&canonical_proj).expect("reload zonda.json undo");
    assert_eq!(
        page_layer_ids(&persisted_undo, "comp-layers", "page-1"),
        vec!["layer-bg", "layer-title", "layer-badge"]
    );
    assert!(find_layer(&persisted_undo, "comp-layers", "page-1", "layer-badge").visible);
    assert!(!find_layer(&persisted_undo, "comp-layers", "page-1", "layer-title").locked);

    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after undo");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(snap.revision, 6);
        assert!(snap.can_redo);
    });

    // --- Run 4b: Scripted Keyboard Redo (3x Mod+Shift+Z) re-applies visibility, lock, and reorder ---
    let redo_script = tmp.path().join("u3b_layers_redo_script.json");
    fs::write(
        &redo_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-layers", "hold": 0.02},
            {"t": 0.20, "type": "key", "name": "z", "cmd": true, "shift": true},
            {"t": 0.36, "type": "key", "name": "z", "cmd": true, "shift": true},
            {"t": 0.52, "type": "key", "name": "z", "cmd": true, "shift": true}
        ]"#,
    )
    .expect("write redo script");
    let redo_tree_path = tmp.path().join("u3b_layers_redone.json");
    let redo_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            redo_script.to_str().expect("redo script"),
            "--tree",
            redo_tree_path.to_str().expect("redo tree"),
            "--fps",
            "120",
            "--at",
            "0.72",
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
            "--deliverable",
            "deliv-layers",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui layers redo script");
    let redo_stderr = String::from_utf8_lossy(&redo_out.stderr);
    assert!(
        redo_out.status.success(),
        "zonda-ui layers redo script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&redo_out.stdout),
        redo_stderr
    );

    let redo_tree = read_verified_tree(&redo_tree_path);
    assert!(
        element_rect(&redo_tree, "layer-item-page-1-layer-badge")[1]
            < element_rect(&redo_tree, "layer-item-page-1-layer-bg")[1]
            && element_rect(&redo_tree, "layer-item-page-1-layer-bg")[1]
                < element_rect(&redo_tree, "layer-item-page-1-layer-title")[1],
        "Redo must re-apply updated visual stacking order badge < bg < title"
    );

    let (_, persisted_redo) = load_project_dir(&canonical_proj).expect("reload zonda.json redo");
    assert_eq!(
        page_layer_ids(&persisted_redo, "comp-layers", "page-1"),
        vec!["layer-title", "layer-bg", "layer-badge"]
    );
    assert!(!find_layer(&persisted_redo, "comp-layers", "page-1", "layer-badge").visible);
    assert!(find_layer(&persisted_redo, "comp-layers", "page-1", "layer-title").locked);

    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after redo");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(snap.revision, 9);
    });

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all 3 U3b snapshot goldens ---
    let golden_checks = [
        ("u3b_layers_tree_en_golden.png", &en_snap, &en_img),
        ("u3b_layers_tree_es_golden.png", &es_snap, &es_img),
        ("u3b_layers_tree_after_ops_en_golden.png", &ops_snap, &ops_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U3b snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing U3b snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    // --- Enforce 120Hz hardware frame-budget gate on `local` reference hardware ---
    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("U3b EN Layers tree", &en_stderr),
            ("U3b ES Layers tree", &es_stderr),
            ("U3b scripted layer ops", &ops_stderr),
            ("U3b scripted Undo", &undo_stderr),
            ("U3b scripted Redo", &redo_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
