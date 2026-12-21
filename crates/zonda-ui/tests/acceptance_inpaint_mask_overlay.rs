//! Frozen acceptance tests for Issue #141 (`zonda-ui` Mask Overlay Mode for `inpaint_edit`:
//! Fluent BCP-47 `en`/`es` localization, `InpaintMaskOverlayState` target/UV/rect/brush/request
//! logic, Command Palette entry, and headless Rune E2E draw/cancel/erase verification with zero
//! layout warnings and non-destructive Smart Media guarantees).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, TextAlignment, TextStyle, Transform2D, import_image_copy, init_project_in_dir,
    save_project_dir, sha256_file,
};
use zonda_proto::{
    InpaintApplyMode, InpaintMask, InpaintMode, MAX_INPAINT_PROMPT_BYTES, NormalizedMaskPoint,
};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::canvas_transform::CanvasViewportTransform;
use zonda_ui::daemon::{DaemonConnection, MediaJobState};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::inpaint_mask::{
    DEFAULT_MASK_BRUSH_RADIUS, INPAINT_MASK_CANCEL_BTN_KEY, INPAINT_MASK_CLEAR_BTN_KEY,
    INPAINT_MASK_ERASE_BTN_KEY, INPAINT_MASK_FILL_BTN_KEY, INPAINT_MASK_OVERLAY_KEY,
    INPAINT_MASK_PROMPT_INPUT_KEY, INPAINT_MASK_REGION_PREFIX, INPAINT_MASK_TOOL_BRUSH_BTN_KEY,
    INPAINT_MASK_TOOL_RECT_BTN_KEY, INPAINT_MASK_TOOLBAR_KEY, InpaintMaskOverlayError,
    InpaintMaskOverlayState, MAX_MASK_BRUSH_RADIUS, MIN_MASK_BRUSH_RADIUS, MaskToolKind,
    PALETTE_CMD_INPAINT_MASK_OVERLAY_ID,
};
use zonda_ui::palette::{PaletteAction, build_palette_items};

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
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid buffer");
    encode_png_bytes(&buf).expect("encode solid png")
}

fn create_inpaint_ui_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Inpaint Studio", "2026-12-21T00:00:00Z")
            .expect("init inpaint UI project");

    let hero_src = scratch_dir.join("hero_photo.png");
    fs::write(&hero_src, make_solid_png_bytes(100, 80, [232, 93, 74, 255]))
        .expect("write hero png");

    let media_hero =
        import_image_copy(&canonical_dir, &hero_src, "media-hero", None).expect("import hero");
    project.media.insert(media_hero.id.clone(), media_hero);

    let comp = Composition {
        id: "comp-canvas".to_string(),
        name: "Canvas Stage".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Interactive Canvas".to_string(),
                width: 320,
                height: 240,
                background: ColorRgba::from_u8(24, 36, 54, 255),
                layers: vec![
                    Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Photo".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 110.0,
                            y: 100.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    },
                    Layer {
                        id: "layer-locked".to_string(),
                        name: "Locked Photo".to_string(),
                        visible: true,
                        locked: true,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 250.0,
                            y: 70.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    },
                    Layer {
                        id: "layer-title".to_string(),
                        name: "Headline".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 200.0,
                            y: 200.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "Zonda Studio".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 20.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: Some(120.0),
                            },
                        },
                    },
                ],
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-canvas".to_string(),
        Deliverable {
            id: "deliv-canvas".to_string(),
            name: "Canvas Poster".to_string(),
            composition_id: "comp-canvas".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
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
fn fluent_i18n_localizes_all_inpaint_mask_overlay_copy_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_keys = [
        "inpaint-mask-overlay-title",
        "inpaint-mask-tool-rect",
        "inpaint-mask-tool-brush",
        "inpaint-mask-clear",
        "inpaint-mask-erase",
        "inpaint-mask-fill",
        "inpaint-mask-cancel",
        "inpaint-mask-prompt-placeholder",
        "inpaint-mask-hint",
        "palette-cmd-inpaint-mask-overlay",
        InpaintMaskOverlayError::NoSelectedLayer.message_key(),
        InpaintMaskOverlayError::NotImageLayer.message_key(),
        InpaintMaskOverlayError::LayerLocked.message_key(),
        InpaintMaskOverlayError::EmptyMask.message_key(),
        InpaintMaskOverlayError::PromptTooLong.message_key(),
    ];

    for key in required_keys {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en catalog missing Fluent key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es catalog missing Fluent key `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolates: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolates: {es:?}"
        );
        assert_ne!(
            en, es,
            "Fluent key `{key}` must be localized differently in en (`{en}`) and es (`{es}`)"
        );
    }
}

#[test]
fn inpaint_mask_overlay_state_validates_target_maps_uv_draws_rects_brushes_and_builds_requests() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir scratch");
    let (_proj_dir, project) = create_inpaint_ui_project(&tmp.path().join("proj"), &scratch);

    let mut state = InpaintMaskOverlayState::new();
    assert!(!state.is_active());
    assert!(!state.has_mask());
    assert_eq!(state.tool(), MaskToolKind::Rect);
    assert_eq!(state.brush_radius(), DEFAULT_MASK_BRUSH_RADIUS);

    // Rejects missing layer, locked layer, and text layer.
    assert_eq!(
        state.enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-missing"),
        Err(InpaintMaskOverlayError::LayerNotFound)
    );
    assert_eq!(
        state.enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-locked"),
        Err(InpaintMaskOverlayError::LayerLocked)
    );
    assert_eq!(
        state.enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-title"),
        Err(InpaintMaskOverlayError::NotImageLayer)
    );
    assert!(!state.is_active());

    // Enters cleanly on unlocked Image Layer `layer-hero`.
    state
        .enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-hero")
        .expect("enter mask overlay on unlocked image layer");
    assert!(state.is_active());
    assert_eq!(state.target_layer_id(), Some("layer-hero"));
    assert_eq!(state.target_asset_id(), Some("media-hero"));
    assert_eq!(state.apply_mode(), InpaintApplyMode::ReplaceLayerAsset);

    // Empty mask refuses to build Erase or Fill requests.
    assert_eq!(
        state.build_erase_request(None),
        Err(InpaintMaskOverlayError::EmptyMask)
    );
    assert_eq!(
        state.build_fill_request(None),
        Err(InpaintMaskOverlayError::EmptyMask)
    );

    // Canvas-to-UV mapping for 100x80 layer centered at (110, 100):
    // top-left is (60, 60) -> (0, 0), center is (110, 100) -> (0.5, 0.5), bottom-right is (160, 140) -> (1, 1).
    let uv_center = state
        .canvas_point_to_layer_uv(&project, "comp-canvas", "page-1", [110.0, 100.0])
        .expect("uv center");
    assert!((uv_center.x - 0.5).abs() < 1e-4 && (uv_center.y - 0.5).abs() < 1e-4);

    let uv_tl = state
        .canvas_point_to_layer_uv(&project, "comp-canvas", "page-1", [60.0, 60.0])
        .expect("uv tl");
    assert!(uv_tl.x.abs() < 1e-4 && uv_tl.y.abs() < 1e-4);

    let uv_clamped = state
        .canvas_point_to_layer_uv(&project, "comp-canvas", "page-1", [999.0, -50.0])
        .expect("uv clamped");
    assert!((uv_clamped.x - 1.0).abs() < 1e-4 && uv_clamped.y.abs() < 1e-4);

    // Draw rectangle mask region (supports reverse drags too).
    state.begin_drag(NormalizedMaskPoint { x: 0.75, y: 0.75 });
    state.update_drag(NormalizedMaskPoint { x: 0.25, y: 0.25 });
    let preview = state.active_rect_preview().expect("active rect preview");
    assert!((preview.x - 0.25).abs() < 1e-4);
    assert!((preview.y - 0.25).abs() < 1e-4);
    assert!((preview.width - 0.5).abs() < 1e-4);
    assert!((preview.height - 0.5).abs() < 1e-4);
    state.end_drag();
    assert!(state.active_rect_preview().is_none());
    assert!(state.has_mask());
    assert_eq!(state.rects().len(), 1);

    let erase_req = state
        .build_erase_request(Some("mock.inpaint.local".to_string()))
        .expect("build erase request");
    erase_req.validate().expect("erase request validates");
    assert_eq!(erase_req.effective_mode(), InpaintMode::Erase);
    assert_eq!(erase_req.prompt, None);
    assert_eq!(erase_req.layer_id.as_deref(), Some("layer-hero"));
    assert_eq!(erase_req.asset_id.as_deref(), Some("media-hero"));
    assert!(matches!(erase_req.mask, InpaintMask::NormalizedRects { .. }));

    // Clear removes all mask geometry.
    state.clear_mask();
    assert!(!state.has_mask());
    assert!(state.rects().is_empty());

    // Switch to Brush tool, clamp radius bounds, draw stroke, and build Fill request.
    state.set_tool(MaskToolKind::Brush);
    state.set_brush_radius(0.0001);
    assert_eq!(state.brush_radius(), MIN_MASK_BRUSH_RADIUS);
    state.set_brush_radius(5.0);
    assert_eq!(state.brush_radius(), MAX_MASK_BRUSH_RADIUS);
    state.set_brush_radius(f32::NAN);
    assert_eq!(state.brush_radius(), MAX_MASK_BRUSH_RADIUS);
    state.set_brush_radius(0.08);

    state.begin_drag(NormalizedMaskPoint { x: 0.2, y: 0.3 });
    state.update_drag(NormalizedMaskPoint { x: 0.5, y: 0.4 });
    state.end_drag();
    assert_eq!(state.strokes().len(), 1);

    state.set_prompt("clean matte ceramic tabletop".to_string());
    state.set_apply_mode(InpaintApplyMode::AddLayerAbove);
    let fill_req = state
        .build_fill_request(None)
        .expect("build fill request");
    fill_req.validate().expect("fill request validates");
    assert_eq!(fill_req.effective_mode(), InpaintMode::Inpaint);
    assert_eq!(
        fill_req.normalized_prompt(),
        Some("clean matte ceramic tabletop")
    );
    assert_eq!(fill_req.apply_mode, InpaintApplyMode::AddLayerAbove);
    assert!(matches!(fill_req.mask, InpaintMask::BrushStrokes { .. }));

    // Oversized prompt rejected cleanly.
    state.set_prompt("p".repeat(MAX_INPAINT_PROMPT_BYTES + 1));
    assert_eq!(
        state.build_fill_request(None),
        Err(InpaintMaskOverlayError::PromptTooLong)
    );

    // Cancel exits overlay mode and clears all mask/prompt state.
    state.cancel();
    assert!(!state.is_active());
    assert!(!state.has_mask());
    assert!(state.prompt().is_empty());

    // Command Palette exposes localized `inpaint.mask_overlay` item in both `en` and `es`.
    let en_catalog = I18nCatalog::bundled().expect("en catalog");
    let en_items = build_palette_items(&en_catalog, None, &[], None);
    let en_inpaint = en_items
        .iter()
        .find(|item| item.id == PALETTE_CMD_INPAINT_MASK_OVERLAY_ID)
        .expect("palette must advertise inpaint.mask_overlay");
    assert_eq!(en_inpaint.action, PaletteAction::EnterInpaintMaskOverlay);
    assert_eq!(
        en_inpaint.title,
        en_catalog
            .lookup_exact_locale("en", "palette-cmd-inpaint-mask-overlay")
            .expect("en palette title")
    );

    let mut es_catalog = I18nCatalog::bundled().expect("es catalog");
    es_catalog.set_locale("es").expect("set es locale");
    let es_items = build_palette_items(&es_catalog, None, &[], None);
    let es_inpaint = es_items
        .iter()
        .find(|item| item.id == PALETTE_CMD_INPAINT_MASK_OVERLAY_ID)
        .expect("es palette must advertise inpaint.mask_overlay");
    assert_eq!(
        es_inpaint.title,
        es_catalog
            .lookup_exact_locale("es", "palette-cmd-inpaint-mask-overlay")
            .expect("es palette title")
    );
    assert_ne!(en_inpaint.title, es_inpaint.title);
}

#[test]
fn headless_rune_inpaint_mask_overlay_draw_cancel_and_erase_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let mock_tool_bin = ensure_bin("zonda-plugin", "zonda-mock-media-tool");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("InpaintMaskStage");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, initial_project) = create_inpaint_ui_project(&project_dir, &scratch_dir);
    let original_hero_transform =
        find_layer(&initial_project, "comp-canvas", "page-1", "layer-hero").transform;
    let orig_asset_path = canonical_proj.join(&initial_project.media["media-hero"].asset_path);
    let orig_asset_sha = sha256_file(&orig_asset_path).expect("sha orig hero");

    // Distinct teal edited PNG written by the mock subprocess inpaint tool.
    let edited_fixture = scratch_dir.join("edited_erase.png");
    fs::write(
        &edited_fixture,
        make_solid_png_bytes(100, 80, [24, 169, 153, 255]),
    )
    .expect("write edited fixture");
    let edited_fixture_sha = sha256_file(&edited_fixture).expect("sha edited fixture");
    assert_ne!(orig_asset_sha, edited_fixture_sha);

    // Install project-local `inpaint_edit` Media Tool manifest without importing `zonda-plugin`.
    let tool_manifest_dir = canonical_proj.join("plugins").join("mock-inpaint-ui");
    fs::create_dir_all(&tool_manifest_dir).expect("mkdir tool manifest dir");
    let tool_manifest_json = json!({
        "schema_version": 1,
        "id": "mock.inpaint.ui",
        "name": "Mock UI Inpaint",
        "version": "0.1.0",
        "kind": "inpaint_edit",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": mock_tool_bin.to_string_lossy(),
            "args_template": [
                "--input-image", "{input_image_path}",
                "--mask", "{mask_path}",
                "--mode", "{mode}",
                "--prompt", "{prompt}",
                "--fixture", edited_fixture.to_string_lossy(),
                "--out", "{output_path}"
            ],
            "env": {},
            "timeout_ms": 15000,
            "max_output_bytes": 2097152,
            "output_extension": "png"
        }
    });
    fs::write(
        tool_manifest_dir.join("tool.json"),
        serde_json::to_string_pretty(&tool_manifest_json).expect("serialize tool.json"),
    )
    .expect("write tool.json");

    let run_ui = |locale: &str, script: Option<&Path>, snap: Option<&Path>, tree: &Path, at: &str| {
        let mut cmd = Command::new(&ui_bin);
        cmd.env("ZONDA_DAEMON_BIN", &zondad_bin);
        if let Some(s) = script {
            cmd.args(["--script", s.to_str().expect("script path")]);
        }
        if let Some(p) = snap {
            cmd.args(["--snap", p.to_str().expect("snap path")]);
        }
        cmd.args([
            "--tree",
            tree.to_str().expect("tree path"),
            "--fps",
            "120",
            "--at",
            at,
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
            "editor-first",
            "--locale",
            locale,
        ]);
        let out = cmd.output().expect("execute headless zonda-ui");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            out.status.success(),
            "headless zonda-ui failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            stderr
        );
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(tree).expect("read tree json"))
                .expect("parse tree json");
        assert_eq!(
            parsed["warnings"],
            Value::Array(vec![]),
            "tree `{}` must have zero warnings, got: {}",
            tree.display(),
            parsed["warnings"]
        );
        parsed
    };

    // --- Run 1: Baseline (no mask overlay by default) ---
    let base_tree = run_ui("en", None, None, &tmp.path().join("base.json"), "0.20");
    assert!(
        find_element(&base_tree, INPAINT_MASK_OVERLAY_KEY).is_none(),
        "inpaint-mask-overlay must NOT appear by default"
    );
    assert!(
        find_element(&base_tree, INPAINT_MASK_TOOLBAR_KEY).is_none(),
        "inpaint-mask-toolbar must NOT appear by default"
    );

    let vp_rect_f64 = element_rect(&base_tree, "canvas-gpu-viewport");
    let vp_rect = [
        vp_rect_f64[0] as f32,
        vp_rect_f64[1] as f32,
        vp_rect_f64[2] as f32,
        vp_rect_f64[3] as f32,
    ];
    let vp_xform = CanvasViewportTransform::new(
        vp_rect,
        320,
        240,
        1.0,
        [0.0, 0.0],
        [0.0, 0.0],
        2.0,
    )
    .expect("viewport transform");

    let hero_pt = vp_xform
        .canvas_to_viewport([110.0, 100.0])
        .expect("hero pt");
    let drag_start = vp_xform
        .canvas_to_viewport([85.0, 80.0])
        .expect("drag start");
    let drag_end = vp_xform
        .canvas_to_viewport([135.0, 120.0])
        .expect("drag end");
    let drag_dx = drag_end[0] - drag_start[0];
    let drag_dy = drag_end[1] - drag_start[1];

    // --- Run 2: Enter Mask Overlay Mode on selected Image Layer in `en` and `es` ---
    let enter_script = tmp.path().join("enter_mask_overlay.json");
    fs::write(
        &enter_script,
        json!([
            {"t": 0.05, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02},
            {"t": 0.14, "type": "key", "name": "m", "cmd": true, "shift": true}
        ])
        .to_string(),
    )
    .expect("write enter script");

    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    for locale in ["en", "es"] {
        let tree = run_ui(
            locale,
            Some(&enter_script),
            None,
            &tmp.path().join(format!("enter_{locale}.json")),
            "0.28",
        );
        for expected_key in [
            INPAINT_MASK_OVERLAY_KEY,
            INPAINT_MASK_TOOLBAR_KEY,
            INPAINT_MASK_TOOL_RECT_BTN_KEY,
            INPAINT_MASK_TOOL_BRUSH_BTN_KEY,
            INPAINT_MASK_CLEAR_BTN_KEY,
            INPAINT_MASK_PROMPT_INPUT_KEY,
            INPAINT_MASK_ERASE_BTN_KEY,
            INPAINT_MASK_FILL_BTN_KEY,
            INPAINT_MASK_CANCEL_BTN_KEY,
        ] {
            assert!(
                find_element(&tree, expected_key).is_some(),
                "locale `{locale}` tree missing expected Mask Overlay key `{expected_key}`"
            );
        }

        let mut texts = Vec::new();
        collect_tree_strings(&tree, &mut texts);
        for ftl_key in [
            "inpaint-mask-tool-rect",
            "inpaint-mask-tool-brush",
            "inpaint-mask-erase",
            "inpaint-mask-cancel",
        ] {
            let localized = catalog
                .lookup_exact_locale(locale, ftl_key)
                .expect("ftl string");
            assert!(
                texts.iter().any(|t| t.contains(&localized)),
                "locale `{locale}` Mask Overlay tree missing localized string `{localized}` (key `{ftl_key}`); got: {texts:?}"
            );
        }
    }

    // --- Run 3: Draw box region -> mask preview region appears & zonda.json revision stays 0 ---
    let draw_script = tmp.path().join("draw_mask_rect.json");
    fs::write(
        &draw_script,
        json!([
            {"t": 0.05, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02},
            {"t": 0.13, "type": "key", "name": "m", "cmd": true, "shift": true},
            {
                "t": 0.22,
                "type": "drag",
                "x": drag_start[0],
                "y": drag_start[1],
                "dx": drag_dx,
                "dy": drag_dy,
                "dur": 0.10
            }
        ])
        .to_string(),
    )
    .expect("write draw script");

    let draw_tree = run_ui(
        "en",
        Some(&draw_script),
        None,
        &tmp.path().join("draw_rect.json"),
        "0.40",
    );
    let first_region_key = format!("{INPAINT_MASK_REGION_PREFIX}0");
    assert!(
        find_element(&draw_tree, &first_region_key).is_some(),
        "drawing a mask rectangle must render `{first_region_key}` in the overlay tree"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after mask draw");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 0,
            "drawing a mask region must NOT mutate zonda.json before submitting"
        );
    });

    // --- Run 4: Cancel with Escape exits cleanly with zero warnings & zero document mutation ---
    let cancel_script = tmp.path().join("cancel_mask.json");
    fs::write(
        &cancel_script,
        json!([
            {"t": 0.05, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02},
            {"t": 0.13, "type": "key", "name": "m", "cmd": true, "shift": true},
            {
                "t": 0.20,
                "type": "drag",
                "x": drag_start[0],
                "y": drag_start[1],
                "dx": drag_dx,
                "dy": drag_dy,
                "dur": 0.08
            },
            {"t": 0.34, "type": "key", "name": "Escape"}
        ])
        .to_string(),
    )
    .expect("write cancel script");

    let cancel_tree = run_ui(
        "en",
        Some(&cancel_script),
        None,
        &tmp.path().join("cancel_mask.json"),
        "0.44",
    );
    assert!(
        find_element(&cancel_tree, INPAINT_MASK_OVERLAY_KEY).is_none(),
        "Escape must exit Mask Overlay Mode cleanly"
    );
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after cancel");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 0,
            "cancelling Mask Overlay Mode must leave zonda.json untouched"
        );
    });

    // --- Run 5: Draw box region & trigger Magic Erase against live zondad ---
    let erase_script = tmp.path().join("trigger_erase.json");
    fs::write(
        &erase_script,
        json!([
            {"t": 0.05, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02},
            {"t": 0.13, "type": "key", "name": "m", "cmd": true, "shift": true},
            {
                "t": 0.20,
                "type": "drag",
                "x": drag_start[0],
                "y": drag_start[1],
                "dx": drag_dx,
                "dy": drag_dy,
                "dur": 0.08
            },
            {"t": 0.34, "type": "tap", "key": INPAINT_MASK_ERASE_BTN_KEY, "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write erase script");

    let erase_snap_path = tmp.path().join("erase_triggered.png");
    let _erase_tree = run_ui(
        "en",
        Some(&erase_script),
        Some(&erase_snap_path),
        &tmp.path().join("erase_triggered.json"),
        "0.48",
    );
    assert!(erase_snap_path.is_file());

    // Poll live zondad until the submitted `inpaint_edit` Media Job succeeds and commits.
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after erase trigger");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut succeeded_asset: Option<(String, String)> = None;
        while Instant::now() < deadline {
            let jobs = conn
                .list_media_jobs(&canonical_proj)
                .await
                .expect("list media jobs");
            if let Some(found) = jobs.iter().find_map(|j| {
                if j.tool_kind == "inpaint_edit"
                    && let MediaJobState::Succeeded {
                        asset_id,
                        relative_path,
                    } = &j.state
                {
                    Some((asset_id.clone(), relative_path.clone()))
                } else {
                    None
                }
            }) {
                succeeded_asset = Some(found);
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let (new_asset_id, new_rel_path) =
            succeeded_asset.expect("UI-triggered inpaint_edit Media Job must succeed in zondad");
        assert_ne!(new_asset_id, "media-hero");
        assert_eq!(
            sha256_file(&canonical_proj.join(&new_rel_path)).expect("new asset sha"),
            edited_fixture_sha
        );
        assert_eq!(
            sha256_file(&orig_asset_path).expect("orig asset sha unchanged"),
            orig_asset_sha,
            "original source Smart Media image must remain strictly unchanged"
        );

        let snap = conn.snapshot(&canonical_proj).await.expect("final snapshot");
        assert!(snap.revision >= 1);
        let hero_after = find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero");
        assert_eq!(
            hero_after.content,
            LayerKind::Image {
                media_id: new_asset_id
            }
        );
        assert_eq!(hero_after.transform, original_hero_transform);
    });

    shutdown_test_daemon(&runtime_dir);
}
