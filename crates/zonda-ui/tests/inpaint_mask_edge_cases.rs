use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_proto::{InpaintMask, MAX_INPAINT_TOTAL_BRUSH_POINTS, NormalizedMaskPoint};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::canvas_transform::CanvasViewportTransform;
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::inpaint_mask::{
    INPAINT_MASK_OVERLAY_KEY, INPAINT_MASK_TOOLBAR_KEY, InpaintMaskOverlayError,
    InpaintMaskOverlayState, MaskToolKind,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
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
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(repo_root());
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(out.status.success());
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

fn seed_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "ChatFirst Mask", "2026-12-21T00:00:00Z")
            .expect("init project");
    let src = scratch_dir.join("hero.png");
    fs::write(&src, make_solid_png_bytes(100, 80, [200, 80, 90, 255])).expect("write hero");
    let media = import_image_copy(&canonical_dir, &src, "media-hero", None).expect("import");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "comp-canvas".to_string(),
        Composition {
            id: "comp-canvas".to_string(),
            name: "Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(20, 30, 44, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero".to_string(),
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
                            media_id: "media-hero".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Poster".to_string(),
            composition_id: "comp-canvas".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    let _ = save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key).expect("element present");
    let arr = el.get("rect").and_then(Value::as_array).expect("rect");
    [
        arr[0].as_f64().expect("x"),
        arr[1].as_f64().expect("y"),
        arr[2].as_f64().expect("w"),
        arr[3].as_f64().expect("h"),
    ]
}

#[test]
fn switching_mask_tool_and_drawing_replaces_prior_mode_without_silent_drop() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir scratch");
    let (_, project) = seed_project(&tmp.path().join("proj"), &scratch);

    let mut state = InpaintMaskOverlayState::new();
    state
        .enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-hero")
        .expect("enter");

    state.begin_drag(NormalizedMaskPoint { x: 0.1, y: 0.1 });
    state.update_drag(NormalizedMaskPoint { x: 0.5, y: 0.5 });
    state.end_drag();
    assert_eq!(state.rects().len(), 1);
    assert!(state.strokes().is_empty());

    // Switching to Brush and starting a stroke clears rects so rendered geometry == submitted mask.
    state.set_tool(MaskToolKind::Brush);
    state.begin_drag(NormalizedMaskPoint { x: 0.3, y: 0.3 });
    state.update_drag(NormalizedMaskPoint { x: 0.7, y: 0.7 });
    state.end_drag();
    assert!(state.rects().is_empty());
    assert_eq!(state.strokes().len(), 1);

    let req = state.build_erase_request(None).expect("build erase");
    assert!(matches!(req.mask, InpaintMask::BrushStrokes { .. }));
}

#[test]
fn brush_overlay_enforces_total_point_cap_dedups_and_rejects_hidden_layer() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir scratch");
    let (_, mut project) = seed_project(&tmp.path().join("proj"), &scratch);

    // Verify new error keys are localized in both en and es catalogs.
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    for locale in ["en", "es"] {
        catalog.set_locale(locale).expect("set locale");
        for err in [
            InpaintMaskOverlayError::LayerHidden,
            InpaintMaskOverlayError::InvalidRequest,
        ] {
            let msg = catalog.lookup(err.message_key());
            assert!(
                !msg.is_empty() && msg != err.message_key(),
                "missing `{locale}` translation for `{}`",
                err.message_key()
            );
        }
    }

    // Hidden Image Layer must be rejected on entry to match reconcile_inpaint_mask_overlay.
    if let CompositionKind::Static { pages } =
        &mut project.compositions.get_mut("comp-canvas").unwrap().body
    {
        pages[0].layers[0].visible = false;
    }
    let mut state = InpaintMaskOverlayState::new();
    assert_eq!(
        state.enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-hero"),
        Err(InpaintMaskOverlayError::LayerHidden)
    );

    // Restore visibility and enter Mask Overlay Mode.
    if let CompositionKind::Static { pages } =
        &mut project.compositions.get_mut("comp-canvas").unwrap().body
    {
        pages[0].layers[0].visible = true;
    }
    state
        .enter_for_selected_layer(&project, "comp-canvas", "page-1", "layer-hero")
        .expect("enter visible unlocked layer");
    state.set_tool(MaskToolKind::Brush);

    // Consecutive duplicate UV points are deduplicated.
    state.begin_drag(NormalizedMaskPoint { x: 0.25, y: 0.25 });
    state.update_drag(NormalizedMaskPoint { x: 0.25, y: 0.25 });
    state.update_drag(NormalizedMaskPoint { x: 0.25, y: 0.25 });
    state.end_drag();
    assert_eq!(state.total_brush_points(), 1);
    state.clear_mask();

    // Attempt to draw 5 strokes × 2,000 distinct points = 10,000 > MAX_INPAINT_TOTAL_BRUSH_POINTS.
    for s in 0..5 {
        state.begin_drag(NormalizedMaskPoint {
            x: (s as f32) * 0.1,
            y: 0.0,
        });
        for i in 1..2_000 {
            let t = (i as f32) / 2_000.0;
            state.update_drag(NormalizedMaskPoint {
                x: ((s as f32) * 0.1 + t * 0.09).min(1.0),
                y: t,
            });
        }
        state.end_drag();
    }

    assert_eq!(
        state.total_brush_points(),
        MAX_INPAINT_TOTAL_BRUSH_POINTS,
        "overlay state must cap cumulative brush points at MAX_INPAINT_TOTAL_BRUSH_POINTS"
    );
    let erase_req = state
        .build_erase_request(None)
        .expect("capped brush mask must build valid erase request");
    erase_req.validate().expect("erase request validates");

    state.set_prompt("soft studio backdrop".to_string());
    let fill_req = state
        .build_fill_request(None)
        .expect("capped brush mask must build valid fill request");
    fill_req.validate().expect("fill request validates");
}

#[test]
fn headless_chat_first_narrow_canvas_mask_overlay_has_zero_warnings_in_en_and_es() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = seed_project(&projects_dir.join("ChatFirstMask"), &scratch_dir);

    let run_ui = |locale: &str, script: Option<&Path>, tree: &Path, at: &str| -> Value {
        let mut cmd = Command::new(&ui_bin);
        cmd.env("ZONDA_DAEMON_BIN", &zondad_bin);
        if let Some(s) = script {
            cmd.args(["--script", s.to_str().expect("script")]);
        }
        cmd.args([
            "--tree",
            tree.to_str().expect("tree"),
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
            "chat-first",
            "--locale",
            locale,
        ]);
        let out = cmd.output().expect("run headless zonda-ui");
        assert!(
            out.status.success(),
            "headless zonda-ui failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(tree).expect("read tree")).expect("json");
        assert_eq!(
            parsed["warnings"],
            Value::Array(vec![]),
            "chat-first `{locale}` must have zero layout warnings, got: {}",
            parsed["warnings"]
        );
        parsed
    };

    let base_tree = run_ui("en", None, &tmp.path().join("base.json"), "0.20");
    let vp_rect_f64 = element_rect(&base_tree, "canvas-gpu-viewport");
    let vp_xform = CanvasViewportTransform::new(
        [
            vp_rect_f64[0] as f32,
            vp_rect_f64[1] as f32,
            vp_rect_f64[2] as f32,
            vp_rect_f64[3] as f32,
        ],
        320,
        240,
        1.0,
        [0.0, 0.0],
        [0.0, 0.0],
        2.0,
    )
    .expect("vp xform");
    let hero_pt = vp_xform
        .canvas_to_viewport([160.0, 120.0])
        .expect("hero pt");

    let enter_script = tmp.path().join("enter_chat_first.json");
    fs::write(
        &enter_script,
        json!([
            {"t": 0.05, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02},
            {"t": 0.14, "type": "key", "name": "m", "cmd": true, "shift": true}
        ])
        .to_string(),
    )
    .expect("write script");

    for locale in ["en", "es"] {
        let tree = run_ui(
            locale,
            Some(&enter_script),
            &tmp.path().join(format!("chat_first_{locale}.json")),
            "0.28",
        );
        assert!(find_element(&tree, INPAINT_MASK_OVERLAY_KEY).is_some());
        assert!(find_element(&tree, INPAINT_MASK_TOOLBAR_KEY).is_some());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(&runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}
