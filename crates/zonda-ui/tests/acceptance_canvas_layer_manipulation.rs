use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat, Layer,
    LayerKind, Page, Project, TextAlignment, TextStyle, Transform2D, eval_static_composition_pages,
    import_image_copy, init_project_in_dir, save_project_dir,
};
use zonda_proto::Command as ProtoCommand;
use zonda_render::{RgbaImageBuffer, compare_rgba_images, encode_png_bytes};
use zonda_ui::canvas_transform::{
    CanvasManipulationState, CanvasViewportTransform, DEFAULT_HANDLE_HIT_RADIUS,
    DRAG_COMMIT_EPSILON, DragCommitOutcome, DragMode, MAX_LAYER_SCALE, MIN_LAYER_SCALE,
    ScaleHandle, apply_preview_transform_to_scene, build_transform_layer_transaction,
    compute_layer_bounds, hit_test_layer_at_canvas_point, hit_test_scale_handle,
    layer_natural_size,
};
use zonda_ui::daemon::{
    DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror, WsEvent,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::viewport::fit_canvas_rect_in_slot;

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

fn make_quadrant_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = match (x < width / 2, y < height / 2) {
                (true, true) => [232, 93, 74, 255],
                (false, true) => [24, 169, 153, 255],
                (true, false) => [245, 158, 11, 255],
                (false, false) => [59, 130, 246, 255],
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("quadrant buffer");
    encode_png_bytes(&buf).expect("encode quadrant png")
}

fn make_solid_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        *chunk = rgba;
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("solid buffer");
    encode_png_bytes(&buf).expect("encode solid png")
}

/// Deterministic static Project with:
/// - `layer-hero`: visible, unlocked (`100x80` centered at `(110, 100)`)
/// - `layer-locked`: visible, locked (`60x60` centered at `(250, 70)`)
/// - `layer-hidden-overlap`: hidden, unlocked (`100x80` centered at `(110, 100)`, sitting on top of `layer-hero`)
/// - `layer-hidden`: hidden, unlocked (`60x60` centered at `(250, 180)`)
fn create_canvas_manipulation_project(project_dir: &Path, scratch_dir: &Path) -> Project {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Canvas Transform Deck", "2026-12-16T00:00:00Z")
            .expect("init canvas transform project");

    let hero_src = scratch_dir.join("hero_quadrants.png");
    let locked_src = scratch_dir.join("locked_badge.png");
    let hidden_src = scratch_dir.join("hidden_badge.png");
    fs::write(&hero_src, make_quadrant_png_bytes(100, 80)).expect("write hero png");
    fs::write(&locked_src, make_solid_png_bytes(60, 60, [139, 92, 246, 255]))
        .expect("write locked png");
    fs::write(&hidden_src, make_solid_png_bytes(60, 60, [236, 72, 153, 255]))
        .expect("write hidden png");

    let media_hero =
        import_image_copy(&canonical_dir, &hero_src, "media-hero", None).expect("import hero");
    let media_locked = import_image_copy(&canonical_dir, &locked_src, "media-locked", None)
        .expect("import locked");
    let media_hidden = import_image_copy(&canonical_dir, &hidden_src, "media-hidden", None)
        .expect("import hidden");
    project.media.insert(media_hero.id.clone(), media_hero);
    project.media.insert(media_locked.id.clone(), media_locked);
    project.media.insert(media_hidden.id.clone(), media_hidden);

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
                        name: "Hero Graphic".to_string(),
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
                        name: "Locked Badge".to_string(),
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
                            media_id: "media-locked".to_string(),
                        },
                    },
                    Layer {
                        id: "layer-hidden-overlap".to_string(),
                        name: "Hidden Overlay".to_string(),
                        visible: false,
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
                        id: "layer-hidden".to_string(),
                        name: "Hidden Badge".to_string(),
                        visible: false,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 250.0,
                            y: 180.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hidden".to_string(),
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

    save_project_dir(&canonical_dir, &project).expect("save canvas transform project");
    project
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

fn first_page<'a>(project: &'a Project, comp_id: &str) -> &'a Page {
    match &project.compositions[comp_id].body {
        CompositionKind::Static { pages } => pages.first().expect("page-1"),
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

fn crop_live_viewport_from_snapshot(
    snap: &image::DynamicImage,
    tree: &Value,
    scale: f32,
    canvas_w: u32,
    canvas_h: u32,
) -> (RgbaImageBuffer, u32, u32) {
    let logical_rect = element_rect(tree, "canvas-gpu-viewport");
    let dev_slot_rect = [
        (logical_rect[0] as f32) * scale,
        (logical_rect[1] as f32) * scale,
        (logical_rect[2] as f32) * scale,
        (logical_rect[3] as f32) * scale,
    ];
    let fitted = fit_canvas_rect_in_slot(dev_slot_rect, canvas_w, canvas_h)
        .expect("fit canvas rect in viewport slot");
    let fx = fitted[0].max(0.0) as u32;
    let fy = fitted[1].max(0.0) as u32;
    let fw = fitted[2] as u32;
    let fh = fitted[3] as u32;
    assert!(fw >= 64 && fh >= 48, "fitted viewport rect too small: {fitted:?}");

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

fn assert_approx_eq(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected} ± {tol}, got {actual}"
    );
}

#[test]
fn coordinate_mapping_accounts_for_letterboxing_zoom_pan_and_effect_site_origin() {
    // 1. Fit parity with fit_canvas_rect_in_slot at scale=1.0, zoom=1.0, pan=[0,0]
    let slot = [100.0, 50.0, 800.0, 400.0];
    let expected_fitted = fit_canvas_rect_in_slot(slot, 1080, 1080).expect("fit square");
    let vp_fit = CanvasViewportTransform::fit(slot, 1080, 1080).expect("vp fit");
    assert_eq!(vp_fit.fitted_rect, expected_fitted);
    assert_eq!(vp_fit.zoom, 1.0);
    assert_eq!(vp_fit.pan, [0.0, 0.0]);
    assert_eq!(vp_fit.pass_origin, [0.0, 0.0]);
    assert_eq!(vp_fit.scale, 1.0);

    // Letterbox boundaries map accurately to Composition corners
    let tl_canvas = vp_fit
        .viewport_to_canvas([expected_fitted[0], expected_fitted[1]])
        .expect("tl canvas");
    assert_approx_eq(tl_canvas[0], 0.0, 1e-3, "tl x");
    assert_approx_eq(tl_canvas[1], 0.0, 1e-3, "tl y");

    let br_canvas = vp_fit
        .viewport_to_canvas([
            expected_fitted[0] + expected_fitted[2],
            expected_fitted[1] + expected_fitted[3],
        ])
        .expect("br canvas");
    assert_approx_eq(br_canvas[0], 1080.0, 1e-3, "br x");
    assert_approx_eq(br_canvas[1], 1080.0, 1e-3, "br y");

    // 2. Non-1.0 zoom + non-zero pan + non-zero EffectSite::origin + Retina scale=2.0
    let vp_zoomed = CanvasViewportTransform::new(
        [120.0, 80.0, 600.0, 400.0],
        320,
        240,
        1.5,
        [24.0, -16.0],
        [180.0, 110.0],
        2.0,
    )
    .expect("zoomed viewport transform");

    let sample_points = [[0.0, 0.0], [160.0, 120.0], [320.0, 240.0], [87.5, 193.25]];
    for canvas_pt in sample_points {
        // Window logical round-trip
        let viewport_pt = vp_zoomed
            .canvas_to_viewport(canvas_pt)
            .expect("canvas_to_viewport");
        let rt_viewport = vp_zoomed
            .viewport_to_canvas(viewport_pt)
            .expect("viewport_to_canvas");
        assert_approx_eq(rt_viewport[0], canvas_pt[0], 1e-3, "viewport rt x");
        assert_approx_eq(rt_viewport[1], canvas_pt[1], 1e-3, "viewport rt y");

        // Slot-local logical round-trip (Rune Drag.x / Drag.y)
        let local_pt = vp_zoomed
            .canvas_to_slot_local(canvas_pt)
            .expect("canvas_to_slot_local");
        assert_approx_eq(
            local_pt[0],
            viewport_pt[0] - vp_zoomed.slot_rect[0],
            1e-3,
            "slot-local offset x",
        );
        assert_approx_eq(
            local_pt[1],
            viewport_pt[1] - vp_zoomed.slot_rect[1],
            1e-3,
            "slot-local offset y",
        );
        let rt_local = vp_zoomed
            .slot_local_to_canvas(local_pt)
            .expect("slot_local_to_canvas");
        assert_approx_eq(rt_local[0], canvas_pt[0], 1e-3, "slot-local rt x");
        assert_approx_eq(rt_local[1], canvas_pt[1], 1e-3, "slot-local rt y");

        // Pass-local device pixel round-trip accounting for EffectSite::origin and scale=2.0
        let pass_pt = vp_zoomed
            .canvas_to_pass_device(canvas_pt)
            .expect("canvas_to_pass_device");
        assert_approx_eq(
            pass_pt[0],
            viewport_pt[0] * 2.0 - 180.0,
            1e-2,
            "pass device origin x",
        );
        assert_approx_eq(
            pass_pt[1],
            viewport_pt[1] * 2.0 - 110.0,
            1e-2,
            "pass device origin y",
        );
        let rt_pass = vp_zoomed
            .pass_device_to_canvas(pass_pt)
            .expect("pass_device_to_canvas");
        assert_approx_eq(rt_pass[0], canvas_pt[0], 1e-3, "pass rt x");
        assert_approx_eq(rt_pass[1], canvas_pt[1], 1e-3, "pass rt y");
    }

    // Delta mapping respects zoom factor (1.5x zoom means same logical drag moves 1/1.5 canvas px)
    let vp_1x = CanvasViewportTransform::new(
        [120.0, 80.0, 600.0, 400.0],
        320,
        240,
        1.0,
        [0.0, 0.0],
        [0.0, 0.0],
        2.0,
    )
    .expect("1x vp");
    let d1 = vp_1x.viewport_delta_to_canvas([60.0, 30.0]).expect("d1");
    let d15 = vp_zoomed
        .viewport_delta_to_canvas([60.0, 30.0])
        .expect("d15");
    assert_approx_eq(d15[0] * 1.5, d1[0], 1e-3, "zoomed delta x");
    assert_approx_eq(d15[1] * 1.5, d1[1], 1e-3, "zoomed delta y");

    // Canvas rect to slot-local logical rect conversion
    let local_rect = vp_zoomed
        .canvas_rect_to_slot_local([60.0, 60.0, 100.0, 80.0])
        .expect("canvas rect to slot local");
    let tl_local = vp_zoomed.canvas_to_slot_local([60.0, 60.0]).expect("tl");
    let br_local = vp_zoomed.canvas_to_slot_local([160.0, 140.0]).expect("br");
    assert_approx_eq(local_rect[0], tl_local[0], 1e-3, "rect x");
    assert_approx_eq(local_rect[1], tl_local[1], 1e-3, "rect y");
    assert_approx_eq(local_rect[2], br_local[0] - tl_local[0], 1e-3, "rect w");
    assert_approx_eq(local_rect[3], br_local[1] - tl_local[1], 1e-3, "rect h");

    // Adversarial invalid / non-finite / zero-dim viewport inputs must return None cleanly
    assert!(CanvasViewportTransform::fit([0.0, 0.0, 400.0, 300.0], 0, 240).is_none());
    assert!(CanvasViewportTransform::fit([0.0, 0.0, 400.0, 300.0], 320, 0).is_none());
    assert!(CanvasViewportTransform::fit([0.0, 0.0, 0.0, 300.0], 320, 240).is_none());
    assert!(CanvasViewportTransform::fit([0.0, 0.0, 400.0, -10.0], 320, 240).is_none());
    assert!(CanvasViewportTransform::fit([f32::NAN, 0.0, 400.0, 300.0], 320, 240).is_none());
    assert!(
        CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            320,
            240,
            0.0,
            [0.0, 0.0],
            [0.0, 0.0],
            1.0
        )
        .is_none()
    );
    assert!(
        CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            320,
            240,
            f32::INFINITY,
            [0.0, 0.0],
            [0.0, 0.0],
            1.0
        )
        .is_none()
    );
    assert!(
        CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            320,
            240,
            1.0,
            [f32::NAN, 0.0],
            [0.0, 0.0],
            1.0
        )
        .is_none()
    );
    assert!(
        CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            320,
            240,
            1.0,
            [0.0, 0.0],
            [f32::NEG_INFINITY, 0.0],
            1.0
        )
        .is_none()
    );
    assert!(
        CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            320,
            240,
            1.0,
            [0.0, 0.0],
            [0.0, 0.0],
            0.0
        )
        .is_none()
    );

    assert!(vp_zoomed.viewport_to_canvas([f32::NAN, 10.0]).is_none());
    assert!(vp_zoomed.canvas_to_viewport([10.0, f32::INFINITY]).is_none());
    assert!(vp_zoomed.slot_local_to_canvas([f32::NEG_INFINITY, 0.0]).is_none());
    assert!(vp_zoomed.pass_device_to_canvas([0.0, f32::NAN]).is_none());
    assert!(vp_zoomed.viewport_delta_to_canvas([f32::NAN, 1.0]).is_none());
}

#[test]
fn hit_testing_respects_z_order_rotation_and_skips_locked_and_hidden_layers() {
    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("project");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let mut project = create_canvas_manipulation_project(&proj_dir, &scratch_dir);

    // Add a second visible unlocked layer partially overlapping `layer-hero`, plus a locked layer
    // sitting right on TOP of `layer-hero`'s top-left quadrant, plus a text layer.
    if let CompositionKind::Static { pages } = &mut project.compositions.get_mut("comp-canvas").expect("comp").body {
        let page = &mut pages[0];
        // Sits on top of layer-hero's right half
        page.layers.push(Layer {
            id: "layer-top-unlocked".to_string(),
            name: "Top Unlocked".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 150.0,
                y: 100.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Image {
                media_id: "media-locked".to_string(), // 60x60 -> [120..180, 70..130]
            },
        });
        // Locked layer directly on top of layer-hero's left half -> must be skipped!
        page.layers.push(Layer {
            id: "layer-top-locked-cover".to_string(),
            name: "Top Locked Cover".to_string(),
            visible: true,
            locked: true,
            opacity: 1.0,
            transform: Transform2D {
                x: 90.0,
                y: 100.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Image {
                media_id: "media-locked".to_string(), // 60x60 -> [60..120, 70..130]
            },
        });
        // Rotated 45° unlocked layer at (60, 200)
        page.layers.push(Layer {
            id: "layer-rotated".to_string(),
            name: "Rotated Diamond".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 60.0,
                y: 200.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 45.0,
            },
            content: LayerKind::Image {
                media_id: "media-locked".to_string(), // 60x60 rotated 45°
            },
        });
        // Multilingual text layer at (180, 200)
        page.layers.push(Layer {
            id: "layer-title".to_string(),
            name: "Headline".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x: 180.0,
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
                    font_size: 24.0,
                    font_weight: 700,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: Some(120.0),
                },
            },
        });
    }

    let page = first_page(&project, "comp-canvas");

    // 1. Overlapping unlocked layers: topmost visible unlocked wins
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [145.0, 100.0]).as_deref(),
        Some("layer-top-unlocked"),
        "topmost visible unlocked layer must win Z-order overlap"
    );

    // 2. Locked layer AND hidden layer sitting ON TOP of `layer-hero`: both are skipped -> `layer-hero` wins!
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [90.0, 100.0]).as_deref(),
        Some("layer-hero"),
        "locked and hidden layers on top must be skipped so visible unlocked layer underneath is hit"
    );

    // 3. Standalone locked layer region -> None
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [250.0, 70.0]),
        None,
        "locked layer must be skipped by hit-testing"
    );

    // 4. Standalone hidden layer region -> None
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [250.0, 180.0]),
        None,
        "hidden layer must be skipped by hit-testing"
    );

    // 5. Empty canvas region -> None
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [10.0, 10.0]),
        None
    );

    // 6. Rotated layer hit-testing: center hits; corner of unrotated AABB outside rotated diamond misses!
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [60.0, 200.0]).as_deref(),
        Some("layer-rotated")
    );
    // For a 60x60 square rotated 45°, half-diagonal is 30*sqrt(2) ~= 42.4, so (+38, 0) hits while (+28, +28) misses!
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [98.0, 200.0]).as_deref(),
        Some("layer-rotated")
    );
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [88.0, 228.0]),
        None,
        "point outside rotated diamond bounds must miss"
    );

    // 7. Text layer has positive natural size and can be hit-tested
    let text_layer = find_layer(&project, "comp-canvas", "page-1", "layer-title");
    let text_size = layer_natural_size(&project, text_layer).expect("text natural size");
    assert!(text_size[0] > 0.0 && text_size[1] > 0.0);
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [180.0, 200.0]).as_deref(),
        Some("layer-title")
    );

    // 8. Scale handle hit-testing in slot-local logical space
    let hero_layer = find_layer(&project, "comp-canvas", "page-1", "layer-hero");
    let hero_size = layer_natural_size(&project, hero_layer).expect("hero size");
    assert_eq!(hero_size, [100.0, 80.0]);
    let hero_bounds =
        compute_layer_bounds(hero_size, hero_layer.transform).expect("hero bounds");
    assert_eq!(hero_bounds.aabb, [60.0, 60.0, 100.0, 80.0]);

    let vp = CanvasViewportTransform::fit([40.0, 20.0, 640.0, 480.0], 320, 240).expect("vp");
    for (idx, expected_handle) in [
        ScaleHandle::TopLeft,
        ScaleHandle::TopRight,
        ScaleHandle::BottomLeft,
        ScaleHandle::BottomRight,
    ]
    .into_iter()
    .enumerate()
    {
        let local_corner = vp
            .canvas_to_slot_local(hero_bounds.corners[idx])
            .expect("corner local");
        assert_eq!(
            hit_test_scale_handle(
                &hero_bounds,
                &vp,
                [local_corner[0] + 2.0, local_corner[1] - 2.0],
                DEFAULT_HANDLE_HIT_RADIUS,
            ),
            Some(expected_handle),
            "handle {expected_handle:?} must hit within hit radius"
        );
    }

    // Adversarial non-finite inputs & non-positive hit radius must return None without panicking
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [f32::NAN, 100.0]),
        None
    );
    assert_eq!(
        hit_test_layer_at_canvas_point(&project, page, [110.0, f32::INFINITY]),
        None
    );
    assert_eq!(
        hit_test_scale_handle(&hero_bounds, &vp, [f32::NAN, 0.0], DEFAULT_HANDLE_HIT_RADIUS),
        None
    );
    assert_eq!(
        hit_test_scale_handle(&hero_bounds, &vp, [0.0, 0.0], 0.0),
        None
    );
    assert!(compute_layer_bounds([0.0, 80.0], Transform2D::identity()).is_none());
    assert!(compute_layer_bounds([100.0, f32::NAN], Transform2D::identity()).is_none());
    assert!(
        compute_layer_bounds(
            [100.0, 80.0],
            Transform2D {
                x: f32::INFINITY,
                ..Transform2D::identity()
            }
        )
        .is_none()
    );
}

#[test]
fn drag_move_and_corner_scale_state_machine_emits_single_atomic_tx_and_handles_adversarial_inputs() {
    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("project");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let project = create_canvas_manipulation_project(&proj_dir, &scratch_dir);
    let page = first_page(&project, "comp-canvas");

    let mut state = CanvasManipulationState::new();
    assert_eq!(state.selected_layer_id(), None);
    assert!(!state.is_dragging());

    // 1. Click-select without moving (no-op click) selects layer and commits ZERO Transactions
    let hit = state.pointer_down(&project, "comp-canvas", page, [110.0, 100.0]);
    assert_eq!(hit.as_deref(), Some("layer-hero"));
    assert_eq!(state.selected_layer_id(), Some("layer-hero"));
    assert!(state.is_dragging());
    let click_outcome = state.pointer_up("Move layer".to_string());
    assert_eq!(
        click_outcome,
        DragCommitOutcome::NoOp,
        "no-op click must commit zero Transactions"
    );
    assert_eq!(
        state.selected_layer_id(),
        Some("layer-hero"),
        "selection persists after click release"
    );
    assert!(!state.is_dragging());

    // 2. Multi-step interactive drag-move produces live preview transforms + live EvaluatedScene
    //    updates with ZERO intermediate Transactions, then commits ONE atomic Transaction on release.
    let base_scene =
        eval_static_composition_pages(&project, "comp-canvas").expect("eval pages")[0].clone();
    assert_eq!(
        state
            .pointer_down(&project, "comp-canvas", page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    assert_eq!(state.active_drag().expect("active drag").mode, DragMode::Move);

    let move_steps = [
        ([125.0, 108.0], 125.0, 108.0),
        ([150.0, 120.0], 150.0, 120.0),
        ([190.0, 140.0], 190.0, 140.0),
    ];
    for (pt, exp_x, exp_y) in move_steps {
        let preview = state.pointer_move(pt).expect("live preview transform");
        assert_approx_eq(preview.x, exp_x, 1e-4, "preview x");
        assert_approx_eq(preview.y, exp_y, 1e-4, "preview y");
        assert_eq!(state.preview_transform_for("layer-hero"), Some(preview));

        // Adversarial non-finite intermediate move must be ignored without corrupting preview
        assert_eq!(state.pointer_move([f32::NAN, 10.0]), None);
        assert_eq!(state.pointer_move([10.0, f32::INFINITY]), None);
        assert_eq!(state.preview_transform_for("layer-hero"), Some(preview));

        // Live preview updates EvaluatedScene cleanly without mutating zondad
        let preview_scene =
            apply_preview_transform_to_scene(&base_scene, "layer-hero", preview);
        let hero_eval = preview_scene
            .layers
            .iter()
            .find_map(|l| match l {
                EvaluatedLayer::Image(img) if img.layer_id == "layer-hero" => Some(img),
                _ => None,
            })
            .expect("hero in preview scene");
        assert_eq!(hero_eval.transform, preview);
    }

    let move_outcome = state.pointer_up("Move layer".to_string());
    match move_outcome {
        DragCommitOutcome::Commit {
            layer_id,
            transform,
            transaction,
        } => {
            assert_eq!(layer_id, "layer-hero");
            assert_approx_eq(transform.x, 190.0, 1e-4, "committed x");
            assert_approx_eq(transform.y, 140.0, 1e-4, "committed y");
            assert_eq!(transaction.label, "Move layer");
            assert_eq!(
                transaction.commands.len(),
                1,
                "drag-move must commit exactly ONE atomic Command"
            );
            assert_eq!(
                transaction.commands[0],
                ProtoCommand::TransformLayer {
                    composition_id: "comp-canvas".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "layer-hero".to_string(),
                    transform,
                }
            );
        }
        other => panic!("expected Commit from drag-move, got {other:?}"),
    }
    assert!(!state.is_dragging());
    assert_eq!(state.preview_transform_for("layer-hero"), None);

    // 3. Cancelled drag (Escape) reverts preview and commits ZERO Transactions
    assert_eq!(
        state
            .pointer_down(&project, "comp-canvas", page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    let _ = state.pointer_move([200.0, 180.0]).expect("moved preview");
    assert_eq!(state.cancel_drag(), DragCommitOutcome::Cancelled);
    assert!(!state.is_dragging());
    assert_eq!(state.preview_transform_for("layer-hero"), None);
    assert_eq!(state.pointer_up("Move layer".to_string()), DragCommitOutcome::NoOp);

    // 4. Dragging and returning within DRAG_COMMIT_EPSILON commits ZERO Transactions
    assert_eq!(
        state
            .pointer_down(&project, "comp-canvas", page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    let _ = state.pointer_move([150.0, 140.0]).expect("out");
    let _ = state
        .pointer_move([110.0 + DRAG_COMMIT_EPSILON * 0.1, 100.0])
        .expect("back");
    assert_eq!(
        state.pointer_up("Move layer".to_string()),
        DragCommitOutcome::NoOp,
        "returning to start transform must commit zero Transactions"
    );

    // 5. Corner handle scale tests for ALL FOUR handles: opposite corner stays anchored!
    // `layer-hero` is 100x80 at (110, 100), so corners are TL=(60,60), TR=(160,60), BL=(60,140), BR=(160,140).
    let scale_cases = [
        (
            ScaleHandle::BottomRight,
            [160.0_f32, 140.0_f32],
            [200.0_f32, 160.0_f32],
            1.4_f32,
            1.25_f32,
            0usize, // TopLeft anchor index
            [60.0_f32, 60.0_f32],
        ),
        (
            ScaleHandle::TopLeft,
            [60.0, 60.0],
            [40.0, 50.0],
            1.2,
            1.125,
            3usize, // BottomRight anchor index
            [160.0, 140.0],
        ),
        (
            ScaleHandle::TopRight,
            [160.0, 60.0],
            [190.0, 40.0],
            1.3,
            1.25,
            2usize, // BottomLeft anchor index
            [60.0, 140.0],
        ),
        (
            ScaleHandle::BottomLeft,
            [60.0, 140.0],
            [35.0, 160.0],
            1.25,
            1.25,
            1usize, // TopRight anchor index
            [160.0, 60.0],
        ),
    ];

    for (handle, start_pt, end_pt, exp_sx, exp_sy, anchor_idx, exp_anchor) in scale_cases {
        assert!(state.begin_scale_handle_drag(
            &project,
            "comp-canvas",
            page,
            "layer-hero",
            handle,
            start_pt,
        ));
        assert_eq!(
            state.active_drag().expect("scale drag").mode,
            DragMode::Scale(handle)
        );
        let preview = state.pointer_move(end_pt).expect("scale preview");
        assert_approx_eq(preview.scale_x, exp_sx, 1e-3, "scale_x");
        assert_approx_eq(preview.scale_y, exp_sy, 1e-3, "scale_y");
        let new_bounds = compute_layer_bounds([100.0, 80.0], preview).expect("scaled bounds");
        assert_approx_eq(
            new_bounds.corners[anchor_idx][0],
            exp_anchor[0],
            1e-3,
            "opposite anchor x",
        );
        assert_approx_eq(
            new_bounds.corners[anchor_idx][1],
            exp_anchor[1],
            1e-3,
            "opposite anchor y",
        );
        let outcome = state.pointer_up("Scale layer".to_string());
        match outcome {
            DragCommitOutcome::Commit {
                layer_id,
                transform,
                transaction,
            } => {
                assert_eq!(layer_id, "layer-hero");
                assert_eq!(transform, preview);
                assert_eq!(transaction.commands.len(), 1);
            }
            other => panic!("expected Commit for {handle:?}, got {other:?}"),
        }
    }

    // 6. Scale clamping: extreme inward or outward drag clamps safely to [MIN_LAYER_SCALE, MAX_LAYER_SCALE]
    assert!(state.begin_scale_handle_drag(
        &project,
        "comp-canvas",
        page,
        "layer-hero",
        ScaleHandle::BottomRight,
        [160.0, 140.0],
    ));
    let collapsed = state.pointer_move([-500.0, -500.0]).expect("clamped min");
    assert_approx_eq(collapsed.scale_x, MIN_LAYER_SCALE, 1e-5, "min scale_x");
    assert_approx_eq(collapsed.scale_y, MIN_LAYER_SCALE, 1e-5, "min scale_y");
    assert!(collapsed.x.is_finite() && collapsed.y.is_finite());

    let giant = state.pointer_move([50_000.0, 50_000.0]).expect("clamped max");
    assert_approx_eq(giant.scale_x, MAX_LAYER_SCALE, 1e-5, "max scale_x");
    assert_approx_eq(giant.scale_y, MAX_LAYER_SCALE, 1e-5, "max scale_y");
    let _ = state.cancel_drag();

    // 7. Adversarial locked & hidden drag attempts are strictly rejected
    assert!(!state.begin_scale_handle_drag(
        &project,
        "comp-canvas",
        page,
        "layer-locked",
        ScaleHandle::BottomRight,
        [280.0, 100.0],
    ));
    assert!(!state.begin_scale_handle_drag(
        &project,
        "comp-canvas",
        page,
        "layer-hidden",
        ScaleHandle::BottomRight,
        [280.0, 210.0],
    ));
    assert!(!state.is_dragging());

    // Clicking empty canvas deselects
    assert_eq!(
        state.pointer_down(&project, "comp-canvas", page, [10.0, 10.0]),
        None
    );
    assert_eq!(state.selected_layer_id(), None);

    // Clicking locked/hidden layer clears selection too
    assert_eq!(
        state
            .pointer_down(&project, "comp-canvas", page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    let _ = state.pointer_up("Move layer".to_string());
    assert_eq!(
        state.pointer_down(&project, "comp-canvas", page, [250.0, 70.0]),
        None
    );
    assert_eq!(state.selected_layer_id(), None);

    // sync_with_page clears selection if layer becomes locked or hidden
    assert_eq!(
        state
            .pointer_down(&project, "comp-canvas", page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    let _ = state.pointer_up("Move layer".to_string());
    let mut locked_page = page.clone();
    locked_page.layers[0].locked = true;
    state.sync_with_page(&locked_page);
    assert_eq!(state.selected_layer_id(), None);

    // build_transform_layer_transaction rejects non-finite Transform2D
    assert!(
        build_transform_layer_transaction(
            "comp-canvas",
            "page-1",
            "layer-hero",
            Transform2D {
                x: f32::NAN,
                ..Transform2D::identity()
            },
            "Invalid".to_string(),
        )
        .is_none()
    );
}

#[test]
fn fluent_canvas_transform_keys_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let plain_keys = [
        "canvas-selection-bounds-label",
        "canvas-handle-top-left-label",
        "canvas-handle-top-right-label",
        "canvas-handle-bottom-left-label",
        "canvas-handle-bottom-right-label",
        "canvas-tx-move-layer",
        "canvas-tx-scale-layer",
    ];

    let mut en_plain = Vec::new();
    for key in plain_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing en translation for `{key}`"
        );
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_plain.push((key, val));
    }

    let mut readout_args = FluentArgs::new();
    readout_args.set("name", "Hero Graphic");
    readout_args.set("x", "190");
    readout_args.set("y", "140");
    readout_args.set("scaleX", "140");
    readout_args.set("scaleY", "125");
    let en_readout = catalog.lookup_args("canvas-selection-readout", &readout_args);
    assert!(
        !en_readout.is_empty() && en_readout != "canvas-selection-readout",
        "missing en translation for `canvas-selection-readout`"
    );
    for expected in ["Hero Graphic", "190", "140", "125"] {
        assert!(
            en_readout.contains(expected),
            "en readout `{en_readout}` missing `{expected}`"
        );
    }
    assert!(!en_readout.contains('\u{2068}') && !en_readout.contains('\u{2069}'));

    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in en_plain {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing es translation for `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, es_val,
            "Fluent key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }

    let es_readout = catalog.lookup_args("canvas-selection-readout", &readout_args);
    assert!(
        !es_readout.is_empty() && es_readout != "canvas-selection-readout",
        "missing es translation for `canvas-selection-readout`"
    );
    assert!(!es_readout.contains('\u{2068}') && !es_readout.contains('\u{2069}'));
    assert_ne!(
        en_readout, es_readout,
        "`canvas-selection-readout` must localize between en and es"
    );
    for expected in ["Hero Graphic", "190", "140", "125"] {
        assert!(
            es_readout.contains(expected),
            "es readout `{es_readout}` missing `{expected}`"
        );
    }
}

#[test]
fn adversarial_layer_firewall_canvas_transform_respects_adr_0001_and_generic_i18n() {
    let root = repo_root();
    let canvas_transform_rs =
        fs::read_to_string(root.join("crates/zonda-ui/src/canvas_transform.rs"))
            .expect("read crates/zonda-ui/src/canvas_transform.rs");

    for forbidden in ["zonda_engine", "zondad"] {
        assert!(
            !canvas_transform_rs.contains(forbidden),
            "canvas_transform.rs must never reference `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !canvas_transform_rs.contains(&forbidden),
            "canvas_transform.rs must not define hardcoded `{forbidden}`"
        );
    }
}

#[tokio::test]
async fn live_zondad_transform_layer_move_scale_undo_and_locked_layer_rejection() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("LiveCanvasTransform");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let initial_project = create_canvas_manipulation_project(&project_dir, &scratch_dir);
    let original_transform =
        find_layer(&initial_project, "comp-canvas", "page-1", "layer-hero").transform;
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical project");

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
        .expect("open project");
    assert_eq!(opened.revision, 0);

    let mut mirror = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline mirror");
    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws");
    let hello = ws
        .next_event()
        .await
        .expect("ws open")
        .expect("hello event");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    // 1. Simulate multi-step drag-move in CanvasManipulationState -> dispatch 1 atomic Transaction
    let mut manip = CanvasManipulationState::new();
    let page = first_page(mirror.project(), "comp-canvas").clone();
    assert_eq!(
        manip
            .pointer_down(mirror.project(), "comp-canvas", &page, [110.0, 100.0])
            .as_deref(),
        Some("layer-hero")
    );
    let _ = manip.pointer_move([135.0, 115.0]);
    let _ = manip.pointer_move([165.0, 130.0]);
    let _ = manip.pointer_move([190.0, 140.0]);
    let move_tx = match manip.pointer_up("Move layer".to_string()) {
        DragCommitOutcome::Commit { transaction, .. } => transaction,
        other => panic!("expected Commit from drag-move, got {other:?}"),
    };

    let move_res = conn
        .dispatch_tx(&canonical_proj, &move_tx)
        .await
        .expect("dispatch move tx");
    assert_eq!(move_res.base_revision, 0);
    assert_eq!(move_res.revision, 1);

    let ws_move = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws move timeout")
        .expect("ws active")
        .expect("decode move ws");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_move)
            .await
            .expect("reconcile move"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    let after_move =
        find_layer(mirror.project(), "comp-canvas", "page-1", "layer-hero").transform;
    assert_approx_eq(after_move.x, 190.0, 1e-4, "live moved x");
    assert_approx_eq(after_move.y, 140.0, 1e-4, "live moved y");

    // 2. Undo move in ONE step -> exact pre-drag transform restored in zondad & mirror
    let undo_move = conn.undo(&canonical_proj).await.expect("undo move");
    assert_eq!(undo_move.revision, 2);
    let ws_undo_move = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws undo move timeout")
        .expect("ws active")
        .expect("decode undo move");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_undo_move)
            .await
            .expect("reconcile undo move"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(
        find_layer(mirror.project(), "comp-canvas", "page-1", "layer-hero").transform,
        original_transform,
        "Undo must revert entire drag-move in one step to exact pre-drag transform"
    );

    // 3. Simulate corner-handle scale -> dispatch 1 atomic Transaction -> verify -> Undo reverts exactly
    let page_rev2 = first_page(mirror.project(), "comp-canvas").clone();
    assert!(manip.begin_scale_handle_drag(
        mirror.project(),
        "comp-canvas",
        &page_rev2,
        "layer-hero",
        ScaleHandle::BottomRight,
        [160.0, 140.0],
    ));
    let _ = manip.pointer_move([180.0, 150.0]);
    let _ = manip.pointer_move([200.0, 160.0]);
    let scale_tx = match manip.pointer_up("Scale layer".to_string()) {
        DragCommitOutcome::Commit { transaction, .. } => transaction,
        other => panic!("expected Commit from scale, got {other:?}"),
    };
    let scale_res = conn
        .dispatch_tx(&canonical_proj, &scale_tx)
        .await
        .expect("dispatch scale tx");
    assert_eq!(scale_res.revision, 3);
    let ws_scale = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws scale timeout")
        .expect("ws active")
        .expect("decode scale ws");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_scale)
            .await
            .expect("reconcile scale"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    let after_scale =
        find_layer(mirror.project(), "comp-canvas", "page-1", "layer-hero").transform;
    assert_approx_eq(after_scale.scale_x, 1.4, 1e-4, "scaled scale_x");
    assert_approx_eq(after_scale.scale_y, 1.25, 1e-4, "scaled scale_y");

    let undo_scale = conn.undo(&canonical_proj).await.expect("undo scale");
    assert_eq!(undo_scale.revision, 4);
    let ws_undo_scale = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws undo scale timeout")
        .expect("ws active")
        .expect("decode undo scale");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_undo_scale)
            .await
            .expect("reconcile undo scale"),
        Some(MirrorSyncOutcome::Applied { revision: 4 })
    );
    assert_eq!(
        find_layer(mirror.project(), "comp-canvas", "page-1", "layer-hero").transform,
        original_transform,
        "Undo must revert entire corner scale in one step to exact pre-scale transform"
    );

    // 4. Adversarial: TransformLayer targeting a locked Layer MUST be rejected by zondad
    let locked_tx = build_transform_layer_transaction(
        "comp-canvas",
        "page-1",
        "layer-locked",
        Transform2D {
            x: 10.0,
            y: 10.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
        "Locked layer tamper attempt".to_string(),
    )
    .expect("syntactically valid tx");
    assert!(
        conn.dispatch_tx(&canonical_proj, &locked_tx).await.is_err(),
        "zondad must reject TransformLayer on a locked Layer"
    );
    let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
    assert_eq!(snap.revision, 4, "rejected tx must not advance revision");

    let _ = ws.close().await;
    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_rune_canvas_layer_select_drag_scale_undo_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("CanvasTransformStage");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let initial_project = create_canvas_manipulation_project(&project_dir, &scratch_dir);
    let original_hero =
        find_layer(&initial_project, "comp-canvas", "page-1", "layer-hero").transform;
    let original_locked =
        find_layer(&initial_project, "comp-canvas", "page-1", "layer-locked").transform;
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical project");

    let run_ui = |script: Option<&Path>, snap: Option<&Path>, tree: &Path, at: &str, extra: &[&str]| {
        let mut cmd = Command::new(&ui_bin);
        cmd.env("ZONDA_DAEMON_BIN", &zondad_bin);
        if let Some(s) = script {
            cmd.args(["--script", s.to_str().expect("script path")]);
        }
        if let Some(p) = snap {
            cmd.args(["--snap", p.to_str().expect("snap path")]);
        }
        cmd.args(extra);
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
            "en",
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
        (parsed, stderr)
    };

    // --- Run 1: Baseline tree capture (no selection initially -> U4a goldens untouched) ---
    let base_tree_path = tmp.path().join("u4b_baseline.json");
    let (base_tree, _) = run_ui(None, None, &base_tree_path, "0.20", &[]);
    for overlay_key in [
        "canvas-selection-bounds",
        "canvas-handle-top-left",
        "canvas-handle-top-right",
        "canvas-handle-bottom-left",
        "canvas-handle-bottom-right",
        "canvas-selection-readout",
    ] {
        assert!(
            find_element(&base_tree, overlay_key).is_none(),
            "selection overlay key `{overlay_key}` must NOT appear before a Layer is selected"
        );
    }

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
    .expect("viewport transform from baseline tree");

    let locked_pt = vp_xform
        .canvas_to_viewport([250.0, 70.0])
        .expect("locked pt");
    let hidden_pt = vp_xform
        .canvas_to_viewport([250.0, 180.0])
        .expect("hidden pt");
    let hero_pt = vp_xform
        .canvas_to_viewport([110.0, 100.0])
        .expect("hero pt");

    let canvas_to_logical_delta = |dcx: f32, dcy: f32| -> [f32; 2] {
        [
            dcx * (vp_xform.fitted_rect[2] / 320.0),
            dcy * (vp_xform.fitted_rect[3] / 240.0),
        ]
    };

    // --- Run 2a: Clicking locked & hidden layer regions selects NOTHING and commits 0 Transactions ---
    let skip_script = tmp.path().join("click_locked_hidden.json");
    fs::write(
        &skip_script,
        serde_json::json!([
            {"t": 0.05, "type": "tap", "x": locked_pt[0], "y": locked_pt[1], "hold": 0.02},
            {"t": 0.14, "type": "tap", "x": hidden_pt[0], "y": hidden_pt[1], "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write skip script");
    let skip_tree_path = tmp.path().join("u4b_skip_locked_hidden.json");
    let (skip_tree, _) = run_ui(Some(&skip_script), None, &skip_tree_path, "0.24", &[]);
    assert!(
        find_element(&skip_tree, "canvas-selection-bounds").is_none(),
        "clicking locked or hidden layers must NOT select them"
    );

    // --- Run 2b: Clicking visible unlocked `layer-hero` selects it + shows 4 handles + 0 Transactions ---
    let select_script = tmp.path().join("select_hero.json");
    fs::write(
        &select_script,
        serde_json::json!([
            {"t": 0.06, "type": "tap", "x": hero_pt[0], "y": hero_pt[1], "hold": 0.02}
        ])
        .to_string(),
    )
    .expect("write select script");
    let selected_snap_path = tmp.path().join("u4b_selected.png");
    let selected_tree_path = tmp.path().join("u4b_selected.json");
    let (selected_tree, selected_stderr) = run_ui(
        Some(&select_script),
        Some(&selected_snap_path),
        &selected_tree_path,
        "0.24",
        &[],
    );

    for expected_key in [
        "canvas-selection-bounds",
        "canvas-handle-top-left",
        "canvas-handle-top-right",
        "canvas-handle-bottom-left",
        "canvas-handle-bottom-right",
        "canvas-selection-readout",
    ] {
        assert!(
            find_element(&selected_tree, expected_key).is_some(),
            "expected `{expected_key}` in tree after clicking visible unlocked layer"
        );
    }
    let selected_bounds_rect = element_rect(&selected_tree, "canvas-selection-bounds");
    let mut selected_texts = Vec::new();
    collect_tree_strings(&selected_tree, &mut selected_texts);
    assert!(
        selected_texts.iter().any(|s| s.contains("Hero Graphic")),
        "selection readout must show selected Layer name, got: {selected_texts:?}"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after select");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 0,
            "click-select without dragging must commit ZERO Transactions"
        );
        assert_eq!(
            find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero").transform,
            original_hero
        );
    });

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&selected_stderr)
            .expect("expected Rune frame-budget summary in selected stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Layer selection had frames > 8.33 ms:\n{selected_stderr}"
        );
    }

    let selected_img = image::open(&selected_snap_path).expect("open selected png");
    let (selected_vp_crop, _, _) =
        crop_live_viewport_from_snapshot(&selected_img, &selected_tree, 2.0, 320, 240);

    // --- Run 3: Drag-move `layer-hero` by (+80, +40) canvas px -> live update + 1 atomic Tx ---
    let [move_dx, move_dy] = canvas_to_logical_delta(80.0, 40.0);
    let drag_move_script = tmp.path().join("drag_move_hero.json");
    fs::write(
        &drag_move_script,
        serde_json::json!([
            {
                "t": 0.06,
                "type": "drag",
                "x": hero_pt[0],
                "y": hero_pt[1],
                "dx": move_dx,
                "dy": move_dy,
                "dur": 0.14
            }
        ])
        .to_string(),
    )
    .expect("write drag_move script");
    let dragged_snap_path = tmp.path().join("u4b_dragged.png");
    let dragged_tree_path = tmp.path().join("u4b_dragged.json");
    let (dragged_tree, dragged_stderr) = run_ui(
        Some(&drag_move_script),
        Some(&dragged_snap_path),
        &dragged_tree_path,
        "0.36",
        settle_flag().as_slice(),
    );

    let dragged_bounds_rect = element_rect(&dragged_tree, "canvas-selection-bounds");
    assert!(
        dragged_bounds_rect[0] > selected_bounds_rect[0] + 20.0
            && dragged_bounds_rect[1] > selected_bounds_rect[1] + 10.0,
        "selection bounds must follow moved Layer (before={selected_bounds_rect:?}, after={dragged_bounds_rect:?})"
    );

    let dragged_img = image::open(&dragged_snap_path).expect("open dragged png");
    let (dragged_vp_crop, _, _) =
        crop_live_viewport_from_snapshot(&dragged_img, &dragged_tree, 2.0, 320, 240);
    let move_pixel_diff =
        compare_rgba_images(&selected_vp_crop, &dragged_vp_crop).expect("compare moved pixels");
    assert!(
        move_pixel_diff.max_channel_delta > 40,
        "drag-move must visibly update rendered canvas artwork (max_delta={})",
        move_pixel_diff.max_channel_delta
    );

    let moved_transform = rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after drag-move");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 1,
            "entire drag-move must commit exactly ONE atomic Transaction (no intermediate commits)"
        );
        let hero_t = find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero").transform;
        assert_approx_eq(hero_t.x, 190.0, 3.0, "persisted drag-move x");
        assert_approx_eq(hero_t.y, 140.0, 3.0, "persisted drag-move y");
        assert_approx_eq(hero_t.scale_x, 1.0, 1e-3, "persisted drag-move scale_x");
        assert_approx_eq(hero_t.scale_y, 1.0, 1e-3, "persisted drag-move scale_y");
        assert_eq!(
            find_layer(&snap.project, "comp-canvas", "page-1", "layer-locked").transform,
            original_locked,
            "locked layer must remain untouched"
        );
        hero_t
    });

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&dragged_stderr)
            .expect("expected Rune frame-budget summary in dragged stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Layer drag-move had frames > 8.33 ms:\n{dragged_stderr}"
        );
    }

    // --- Run 4a: Corner-handle scale via `canvas-handle-bottom-right` -> 1 atomic Tx (rev 2) ---
    let moved_hero_pt = vp_xform
        .canvas_to_viewport([moved_transform.x, moved_transform.y])
        .expect("moved hero pt");
    let [scale_dx, scale_dy] = canvas_to_logical_delta(40.0, 20.0);
    let scale_script = tmp.path().join("scale_hero.json");
    fs::write(
        &scale_script,
        serde_json::json!([
            {"t": 0.05, "type": "tap", "x": moved_hero_pt[0], "y": moved_hero_pt[1], "hold": 0.02},
            {
                "t": 0.14,
                "type": "drag",
                "key": "canvas-handle-bottom-right",
                "dx": scale_dx,
                "dy": scale_dy,
                "dur": 0.12
            }
        ])
        .to_string(),
    )
    .expect("write scale script");
    let scaled_tree_path = tmp.path().join("u4b_scaled.json");
    let (scaled_tree, scaled_stderr) =
        run_ui(Some(&scale_script), None, &scaled_tree_path, "0.42", settle_flag().as_slice());

    let scaled_bounds_rect = element_rect(&scaled_tree, "canvas-selection-bounds");
    assert!(
        scaled_bounds_rect[2] > dragged_bounds_rect[2] + 15.0
            && scaled_bounds_rect[3] > dragged_bounds_rect[3] + 8.0,
        "corner handle drag must visibly grow selection bounds (before={dragged_bounds_rect:?}, after={scaled_bounds_rect:?})"
    );

    let scaled_transform = rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after scale");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(
            snap.revision, 2,
            "corner handle scale must commit exactly ONE additional atomic Transaction"
        );
        let hero_t = find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero").transform;
        assert!(
            hero_t.scale_x > 1.25 && hero_t.scale_y > 1.12,
            "expected positive scale increase from bottom-right drag, got {hero_t:?}"
        );
        // Top-left corner must remain anchored near pre-scale top-left
        let pre_tl_x = moved_transform.x - 50.0;
        let pre_tl_y = moved_transform.y - 40.0;
        let post_tl_x = hero_t.x - 50.0 * hero_t.scale_x;
        let post_tl_y = hero_t.y - 40.0 * hero_t.scale_y;
        assert_approx_eq(post_tl_x, pre_tl_x, 3.0, "scale top-left anchor x");
        assert_approx_eq(post_tl_y, pre_tl_y, 3.0, "scale top-left anchor y");
        hero_t
    });

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&scaled_stderr)
            .expect("expected Rune frame-budget summary in scaled stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Layer corner scale had frames > 8.33 ms:\n{scaled_stderr}"
        );
    }

    // --- Run 4b: Undo scale (Cmd+Z) -> reverts to exact post-move transform (rev 3) ---
    let scaled_hero_pt = vp_xform
        .canvas_to_viewport([scaled_transform.x, scaled_transform.y])
        .expect("scaled hero pt");
    let undo_scale_script = tmp.path().join("undo_scale.json");
    fs::write(
        &undo_scale_script,
        serde_json::json!([
            {"t": 0.05, "type": "tap", "x": scaled_hero_pt[0], "y": scaled_hero_pt[1], "hold": 0.02},
            {"t": 0.14, "type": "key", "name": "z", "cmd": true}
        ])
        .to_string(),
    )
    .expect("write undo scale script");
    let undo_scale_tree_path = tmp.path().join("u4b_undo_scale.json");
    let (_undo_scale_tree, _) =
        run_ui(Some(&undo_scale_script), None, &undo_scale_tree_path, "0.30", &["--settle"]);

    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after undo scale");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(snap.revision, 3, "Undo of scale must advance revision to 3");
        assert_eq!(
            find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero").transform,
            moved_transform,
            "Undo after corner scale must revert to exact pre-scale (post-move) transform"
        );
    });

    // --- Run 4c: Undo drag-move (Cmd+Z) -> exact pre-drag transform in zondad AND zonda-ui viewport ---
    let undo_move_script = tmp.path().join("undo_move.json");
    fs::write(
        &undo_move_script,
        serde_json::json!([
            {"t": 0.05, "type": "tap", "x": moved_hero_pt[0], "y": moved_hero_pt[1], "hold": 0.02},
            {"t": 0.14, "type": "key", "name": "z", "cmd": true}
        ])
        .to_string(),
    )
    .expect("write undo move script");
    let undone_snap_path = tmp.path().join("u4b_undone.png");
    let undone_tree_path = tmp.path().join("u4b_undone.json");
    let (undone_tree, undone_stderr) = run_ui(
        Some(&undo_move_script),
        Some(&undone_snap_path),
        &undone_tree_path,
        "0.32",
        settle_flag().as_slice(),
    );

    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect zondad after undo move");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(snap.revision, 4, "Undo of move must advance revision to 4");
        assert_eq!(
            find_layer(&snap.project, "comp-canvas", "page-1", "layer-hero").transform,
            original_hero,
            "Undo after drag-move must revert to exact pre-drag transform in zondad"
        );
    });

    // Selection bounds and rendered viewport pixels must match original pre-drag selected state!
    let undone_bounds_rect = element_rect(&undone_tree, "canvas-selection-bounds");
    for i in 0..4 {
        assert!(
            (undone_bounds_rect[i] - selected_bounds_rect[i]).abs() <= 1.0,
            "undone selection bounds[{i}] must match pre-drag selected bounds (before={selected_bounds_rect:?}, undone={undone_bounds_rect:?})"
        );
    }

    let undone_img = image::open(&undone_snap_path).expect("open undone png");
    let (undone_vp_crop, _, _) =
        crop_live_viewport_from_snapshot(&undone_img, &undone_tree, 2.0, 320, 240);
    let undo_parity =
        compare_rgba_images(&selected_vp_crop, &undone_vp_crop).expect("compare undo parity");
    assert!(
        undo_parity.max_channel_delta <= 2 || undo_parity.psnr_db >= 45.0,
        "undone GPU viewport pixels must match pre-drag selected viewport (max_delta={}, psnr={:.2} dB)",
        undo_parity.max_channel_delta,
        undo_parity.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&undone_stderr)
            .expect("expected Rune frame-budget summary in undone stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Layer undo had frames > 8.33 ms:\n{undone_stderr}"
        );
    }

    // --- Snapshot golden verification ---
    let update_goldens = std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let golden_checks = [
        ("u4b_layer_selected_en_golden.png", &selected_snap_path, &selected_img),
        ("u4b_layer_dragged_en_golden.png", &dragged_snap_path, &dragged_img),
        ("u4b_layer_undone_en_golden.png", &undone_snap_path, &undone_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if update_goldens {
            fs::copy(actual_path, &golden_path).expect("write U4b snapshot golden");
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

    shutdown_test_daemon(&runtime_dir);
}
