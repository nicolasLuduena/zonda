use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use image::GenericImageView;
use rune::wgpu;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, Transform2D, eval_static_composition_pages, import_image_copy, init_project_in_dir,
    save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, DiffKind, DocumentDiff, Transaction};
use zonda_render::{
    DeviceKey as RenderDeviceKey, OffscreenGpu, RgbaImageBuffer, SceneRenderer, compare_rgba_images,
    decode_png_bytes, encode_png_bytes,
};
use zonda_ui::daemon::{
    BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror,
    WsEvent,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::viewport::{
    ViewportCompositor, build_add_page_transaction, build_reorder_page_transaction,
    build_viewport_draw_params, evaluate_active_static_canvas, fit_canvas_rect_in_slot,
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

fn make_quadrant_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = match (x < width / 2, y < height / 2) {
                (true, true) => [232, 93, 74, 255],   // warm coral
                (false, true) => [24, 169, 153, 255], // studio teal
                (true, false) => [245, 158, 11, 255], // direction-c amber
                (false, false) => [59, 130, 246, 255], // crisp cobalt
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("quadrant buffer");
    encode_png_bytes(&buf).expect("encode quadrant png")
}

fn make_striped_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let band = ((x / 40) + (y / 40)) % 3;
            let color: [u8; 4] = match band {
                0 => [16, 185, 129, 255],  // emerald
                1 => [217, 70, 239, 255],  // vivid magenta
                _ => [250, 204, 21, 255],  // bright gold
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("striped buffer");
    encode_png_bytes(&buf).expect("encode striped png")
}

/// Creates a deterministic 3-page static Composition Project with imported PNG layers.
fn create_multipage_static_project(project_dir: &Path, scratch_dir: &Path) -> Project {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Launch Carousel", "2026-12-15T00:00:00Z")
            .expect("init multipage project");

    let src_p1 = scratch_dir.join("hero_quadrants.png");
    let src_p2 = scratch_dir.join("product_grid.png");
    fs::write(&src_p1, make_quadrant_png_bytes(240, 160)).expect("write src p1");
    fs::write(&src_p2, make_striped_png_bytes(240, 160)).expect("write src p2");

    let media1 = import_image_copy(&canonical_dir, &src_p1, "media-hero", None)
        .expect("import media-hero");
    let media2 = import_image_copy(&canonical_dir, &src_p2, "media-grid", None)
        .expect("import media-grid");
    project.media.insert(media1.id.clone(), media1);
    project.media.insert(media2.id.clone(), media2);

    let comp = Composition {
        id: "comp-carousel".to_string(),
        name: "Launch Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Hero Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(24, 36, 54, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Graphic".to_string(),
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
                },
                Page {
                    id: "page-2".to_string(),
                    name: "Product Grid".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(74, 37, 24, 255),
                    layers: vec![Layer {
                        id: "layer-grid".to_string(),
                        name: "Product Tiles".to_string(),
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
                            media_id: "media-grid".to_string(),
                        },
                    }],
                },
                Page {
                    id: "page-3".to_string(),
                    name: "Call to Action".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(18, 54, 44, 255),
                    layers: Vec::new(),
                },
            ],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-carousel".to_string(),
        Deliverable {
            id: "deliv-carousel".to_string(),
            name: "Carousel Pack".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save multipage project");
    project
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

#[test]
fn viewport_compositor_honors_origin_scissor_srgb_blend_device_key_release_gpu_and_idle() {
    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("project");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");
    let project = create_multipage_static_project(&proj_dir, &scratch_dir);
    let canonical_proj = fs::canonicalize(&proj_dir).expect("canonical project");

    let active = evaluate_active_static_canvas(
        &canonical_proj,
        &project,
        0,
        Some("deliv-carousel"),
        None,
        Some("page-1"),
    )
    .expect("evaluate active static canvas");

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu device");
    let mut compositor = ViewportCompositor::new();

    // Idle at rest: animating() == false and zero GPU allocations before first render
    assert!(!compositor.is_animating());
    assert!(!compositor.has_gpu_resources());
    assert_eq!(compositor.device_key(), None);

    // 1. Isolated Rgba16Float layer with non-zero origin, scissor, and srgb_blend = true
    let params_iso = build_viewport_draw_params(
        [60.0, 40.0, 240.0, 180.0],
        [40.0, 20.0],
        [320, 240],
        [20, 20, 240, 180],
        wgpu::TextureFormat::Rgba16Float,
        true,
        1.0,
        active.scene.canvas_width,
        active.scene.canvas_height,
    )
    .expect("isolated layer draw params");
    assert_eq!(params_iso.origin, [40.0, 20.0]);
    assert_eq!(params_iso.scissor, [20, 20, 240, 180]);
    assert!(params_iso.srgb_blend);

    let tex_iso = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test isolated rgba16f target"),
        size: wgpu::Extent3d {
            width: 320,
            height: 240,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view_iso = tex_iso.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc1 = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut pass = enc1.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view_iso,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        compositor
            .render_scene_into_pass(
                gpu.device_key(),
                gpu.device(),
                gpu.queue(),
                &mut pass,
                &active,
                &params_iso,
            )
            .expect("render into isolated Rgba16Float pass");
    }
    gpu.queue().submit(Some(enc1.finish()));

    assert!(compositor.has_gpu_resources());
    assert_eq!(compositor.device_key(), Some(gpu.device_key()));
    assert!(compositor.pipeline_cached_for(wgpu::TextureFormat::Rgba16Float));
    assert!(!compositor.is_animating());

    // 2. Second format (Bgra8UnormSrgb, srgb_blend = false) caches second per-format pipeline
    let params_srgb = build_viewport_draw_params(
        [0.0, 0.0, 320.0, 240.0],
        [0.0, 0.0],
        [320, 240],
        [0, 0, 320, 240],
        wgpu::TextureFormat::Bgra8UnormSrgb,
        false,
        1.0,
        active.scene.canvas_width,
        active.scene.canvas_height,
    )
    .expect("srgb target draw params");
    assert!(!params_srgb.srgb_blend);

    let tex_srgb = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test bgra8unormsrgb target"),
        size: wgpu::Extent3d {
            width: 320,
            height: 240,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view_srgb = tex_srgb.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc2 = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut pass = enc2.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view_srgb,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        compositor
            .render_scene_into_pass(
                gpu.device_key(),
                gpu.device(),
                gpu.queue(),
                &mut pass,
                &active,
                &params_srgb,
            )
            .expect("render into Bgra8UnormSrgb pass");
    }
    gpu.queue().submit(Some(enc2.finish()));

    assert_eq!(compositor.cached_pipeline_count(), 2);
    assert!(compositor.pipeline_cached_for(wgpu::TextureFormat::Bgra8UnormSrgb));

    // 3. DeviceKey mismatch triggers GPU resource rebuild
    let next_key = RenderDeviceKey(gpu.device_key().0.saturating_add(1));
    assert!(compositor.ensure_device(next_key, gpu.device()));
    assert_eq!(compositor.device_key(), Some(next_key));
    assert_eq!(compositor.cached_pipeline_count(), 0);
    assert!(!compositor.ensure_device(next_key, gpu.device()));

    // 4. release_gpu() drops all GPU handles and clears DeviceKey
    compositor.release_gpu_resources();
    assert!(!compositor.has_gpu_resources());
    assert_eq!(compositor.device_key(), None);
    assert_eq!(compositor.cached_pipeline_count(), 0);
    assert!(!compositor.is_animating());

    // 5. Out-of-bounds scissor & non-finite inputs safely skip drawing
    assert!(
        build_viewport_draw_params(
            [0.0, 0.0, 200.0, 200.0],
            [0.0, 0.0],
            [200, 200],
            [250, 0, 100, 100],
            wgpu::TextureFormat::Rgba16Float,
            true,
            1.0,
            320,
            240,
        )
        .is_none()
    );
    assert!(
        build_viewport_draw_params(
            [f32::NAN, 0.0, 200.0, 200.0],
            [0.0, 0.0],
            [200, 200],
            [0, 0, 200, 200],
            wgpu::TextureFormat::Rgba16Float,
            true,
            1.0,
            320,
            240,
        )
        .is_none()
    );
}

#[test]
fn adversarial_layer_firewall_zero_rune_outside_zonda_ui_and_no_engine_in_ui() {
    let root = repo_root();

    for crate_name in ["zonda-render", "zonda-doc"] {
        let cargo_toml =
            fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
                .expect("read Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "{crate_name}/Cargo.toml must have zero rune dependencies"
        );
        let src_dir = root.join("crates").join(crate_name).join("src");
        for entry in fs::read_dir(&src_dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let contents = fs::read_to_string(&path).expect("read rs file");
                assert!(
                    !contents.contains("use rune") && !contents.contains("rune::"),
                    "{} must never import rune (ADR-0001)",
                    path.display()
                );
            }
        }
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read zonda-ui/Cargo.toml");
    let ui_dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .collect();
    assert!(
        ui_dep_lines
            .iter()
            .any(|line| line.trim_start().starts_with("zonda-render")),
        "zonda-ui must link zonda-render in-process"
    );
    assert!(
        !ui_dep_lines
            .iter()
            .any(|line| line.trim_start().starts_with("zonda-engine")),
        "zonda-ui must NEVER depend on zonda-engine (ADR-0001)"
    );
    assert!(
        !ui_dep_lines
            .iter()
            .any(|line| line.trim_start().starts_with("zondad")),
        "zonda-ui must NEVER link zondad directly (ADR-0001)"
    );

    let viewport_rs = fs::read_to_string(root.join("crates/zonda-ui/src/viewport.rs"))
        .expect("read viewport.rs");
    for forbidden in ["zonda_engine", "zondad"] {
        assert!(
            !viewport_rs.contains(forbidden),
            "viewport.rs must not reference `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !viewport_rs.contains(&forbidden),
            "viewport.rs must not contain `{forbidden}`"
        );
    }
}

#[test]
fn fluent_slide_strip_and_viewport_keys_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let plain_keys = [
        "pane-canvas-static-title",
        "pane-canvas-static-subtitle",
        "viewport-static-badge",
        "viewport-gpu-aria-label",
        "slide-strip-heading",
        "slide-strip-add-page",
        "slide-strip-add-page-tooltip",
        "slide-strip-move-left",
        "slide-strip-move-left-tooltip",
        "slide-strip-move-right",
        "slide-strip-move-right-tooltip",
        "slide-strip-tx-add-page",
        "slide-strip-tx-reorder-page",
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

    let mut pos_args = FluentArgs::new();
    pos_args.set("index", 2_i64);
    pos_args.set("total", 4_i64);
    let en_pos = catalog.lookup_args("viewport-page-position", &pos_args);
    assert_eq!(en_pos, "Page 2 / 4");

    let mut count_args = FluentArgs::new();
    count_args.set("count", 3_i64);
    let en_count = catalog.lookup_args("slide-strip-page-count", &count_args);
    assert_eq!(en_count, "3 pages");

    let mut name_args = FluentArgs::new();
    name_args.set("index", 4_i64);
    let en_slide_name = catalog.lookup_args("slide-strip-default-page-name", &name_args);
    assert_eq!(en_slide_name, "Slide 4");

    let mut err_args = FluentArgs::new();
    err_args.set("reason", "conflict");
    let en_err = catalog.lookup_args("tx-dispatch-failed", &err_args);
    assert!(en_err.contains("conflict"));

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

    let es_pos = catalog.lookup_args("viewport-page-position", &pos_args);
    assert_eq!(es_pos, "Página 2 / 4");
    let es_count = catalog.lookup_args("slide-strip-page-count", &count_args);
    assert_eq!(es_count, "3 páginas");
    let es_slide_name = catalog.lookup_args("slide-strip-default-page-name", &name_args);
    assert_eq!(es_slide_name, "Diapositiva 4");
    let es_err = catalog.lookup_args("tx-dispatch-failed", &err_args);
    assert!(es_err.contains("conflict") && es_err != en_err);
}

#[tokio::test]
async fn live_ws_diff_updates_mirror_incrementally_and_revision_gap_triggers_http_resync() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("LiveMirrorDeck");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    create_multipage_static_project(&project_dir, &scratch_dir);
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical proj");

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
        .expect("open multipage project");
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
        .expect("hello event");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    // Start a DaemonBridge with a wake counter to confirm live WS diffs wake an idle UI immediately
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

    // 1. Dispatch AddPage via zondad -> live WS diff updates mirror incrementally (rev 0 -> 1)
    let pages_before = match &mirror.project().compositions["comp-carousel"].body {
        CompositionKind::Static { pages } => pages.clone(),
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    let (new_page_id, add_tx) = build_add_page_transaction(
        "comp-carousel",
        &pages_before,
        0,
        "Slide 4".to_string(),
        "Add slide".to_string(),
    )
    .expect("build add page tx");
    assert_eq!(new_page_id, "page-4");

    let tx_resp = conn
        .dispatch_tx(&canonical_proj, &add_tx)
        .await
        .expect("dispatch add page tx");
    assert_eq!(tx_resp.base_revision, 0);
    assert_eq!(tx_resp.revision, 1);

    let ws_ev1 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff timeout")
        .expect("ws stream active")
        .expect("decode ws diff");
    let outcome1 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev1)
        .await
        .expect("reconcile add page diff");
    assert_eq!(outcome1, Some(MirrorSyncOutcome::Applied { revision: 1 }));

    let eval_after_add = evaluate_active_static_canvas(
        mirror.project_dir(),
        mirror.project(),
        mirror.revision(),
        Some("deliv-carousel"),
        None,
        Some("page-4"),
    )
    .expect("evaluate added page-4");
    assert_eq!(eval_after_add.page_count, 4);
    assert_eq!(eval_after_add.page_id, "page-4");
    assert_eq!(eval_after_add.revision, 1);

    // Wait for DaemonBridge to receive the live WS diff and invoke waker()
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut bridge_synced_rev1 = false;
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced { mirror: m, .. } = ev
                && m.revision() >= 1
            {
                bridge_synced_rev1 = true;
            }
        }
        if bridge_synced_rev1 && wake_count.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        bridge_synced_rev1 && wake_count.load(Ordering::SeqCst) > 0,
        "live WS diff must update DaemonBridge mirror and wake UI for immediate redraw"
    );

    // 2. Dispatch ReorderPage via zondad -> live WS diff updates page order incrementally (rev 1 -> 2)
    let pages_rev1 = match &mirror.project().compositions["comp-carousel"].body {
        CompositionKind::Static { pages } => pages.clone(),
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    let reorder_tx = build_reorder_page_transaction(
        "comp-carousel",
        &pages_rev1,
        "page-4",
        0,
        "Reorder slide".to_string(),
    )
    .expect("build reorder tx");
    let tx_resp2 = conn
        .dispatch_tx(&canonical_proj, &reorder_tx)
        .await
        .expect("dispatch reorder tx");
    assert_eq!(tx_resp2.revision, 2);

    let ws_ev2 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws reorder diff timeout")
        .expect("ws stream active")
        .expect("decode ws reorder diff");
    let outcome2 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev2)
        .await
        .expect("reconcile reorder diff");
    assert_eq!(outcome2, Some(MirrorSyncOutcome::Applied { revision: 2 }));

    let order_rev2: Vec<&str> = match &mirror.project().compositions["comp-carousel"].body {
        CompositionKind::Static { pages } => pages.iter().map(|p| p.id.as_str()).collect(),
        CompositionKind::Timed { .. } => panic!("expected static"),
    };
    assert_eq!(order_rev2, vec!["page-4", "page-1", "page-2", "page-3"]);

    // 3. Simulated revision gap triggers authenticated HTTP full-state snapshot resync
    let gap_event = WsEvent::Diff {
        project_dir: canonical_proj.to_string_lossy().into_owned(),
        base_revision: 42,
        revision: 43,
        diff: DocumentDiff {
            base_revision: 42,
            revision: 43,
            kind: DiffKind::Commit,
            label: "Simulated gap".to_string(),
            ops: Vec::new(),
        },
    };
    let gap_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &gap_event)
        .await
        .expect("resync on simulated revision gap");
    assert_eq!(
        gap_outcome,
        Some(MirrorSyncOutcome::Resynced {
            expected_base_revision: 2,
            observed_base_revision: 42,
            revision: 2,
        })
    );
    assert_eq!(mirror.revision(), 2);

    // Also test a stale mirror lagging behind live zondad catches up completely on gap resync
    let stale_project = Project::new("Stale Local", "2026-12-15T00:00:00Z").expect("stale");
    let mut stale_mirror = ReadOnlyMirror::from_parts(canonical_proj.clone(), 0, stale_project);
    let catchup = stale_mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev2)
        .await
        .expect("stale mirror gap resync");
    assert_eq!(
        catchup,
        Some(MirrorSyncOutcome::Resynced {
            expected_base_revision: 0,
            observed_base_revision: 1,
            revision: 2,
        })
    );
    assert_eq!(stale_mirror.project().title, "Launch Carousel");
    assert_eq!(stale_mirror.revision(), 2);

    let _ = ws.close().await;
    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_rune_static_viewport_render_parity_slide_strip_en_es_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("StaticDeck");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let project = create_multipage_static_project(&project_dir, &scratch_dir);
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical project");

    // --- Run 1: Multi-page static Composition (`en`, Editor-First, Page 1) + H-5 parity + golden ---
    let p1_en_snap = tmp.path().join("u4a_p1_en.png");
    let p1_en_tree_path = tmp.path().join("u4a_p1_en.json");
    let p1_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            p1_en_snap.to_str().expect("p1 snap"),
            "--tree",
            p1_en_tree_path.to_str().expect("p1 tree"),
            "--fps",
            "120",
            "--at",
            "0.2",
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
        ])
        .output()
        .expect("run zonda-ui static viewport en");
    let p1_stderr = String::from_utf8_lossy(&p1_out.stderr);
    assert!(
        p1_out.status.success(),
        "zonda-ui static viewport en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&p1_out.stdout),
        p1_stderr
    );

    let p1_tree: Value =
        serde_json::from_str(&fs::read_to_string(&p1_en_tree_path).expect("read p1 tree"))
            .expect("parse p1 tree");
    assert_eq!(
        p1_tree["warnings"],
        Value::Array(vec![]),
        "static viewport en tree must have zero warnings, got: {}",
        p1_tree["warnings"]
    );

    // Static Composition MUST hide timeline chrome and show Slide Strip + GPU viewport
    assert!(
        find_element(&p1_tree, "slot-canvas-timeline").is_none(),
        "timeline chrome must be hidden for static Compositions"
    );
    for expected_key in [
        "canvas-gpu-viewport",
        "slot-slide-strip",
        "slide-card-page-1",
        "slide-card-page-2",
        "slide-card-page-3",
        "btn-slide-add-page",
        "btn-slide-move-left",
        "btn-slide-move-right",
    ] {
        assert!(
            find_element(&p1_tree, expected_key).is_some(),
            "expected key `{expected_key}` in static viewport tree"
        );
    }
    assert_eq!(
        find_element(&p1_tree, "slide-card-page-1")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "page-1 must be initially selected in the Slide Strip"
    );

    // Cross-format render parity check (H-5): live zonda-ui viewport vs zonda-render offscreen PNG
    let p1_img = image::open(&p1_en_snap).expect("open p1 snap");
    let (live_p1_crop, crop_w, crop_h) =
        crop_live_viewport_from_snapshot(&p1_img, &p1_tree, 2.0, 320, 240);

    let offscreen_gpu = OffscreenGpu::new().expect("init offscreen gpu for H-5 parity");
    let mut offscreen_renderer = SceneRenderer::new();
    let eval_pages =
        eval_static_composition_pages(&project, "comp-carousel").expect("eval static pages");
    let mut p1_scene = eval_pages[0].clone();
    p1_scene.output_width = crop_w;
    p1_scene.output_height = crop_h;
    let p1_export_path = canonical_proj.join("exports").join("h5_parity_p1.png");
    let _ = offscreen_gpu
        .export_scene_png(&mut offscreen_renderer, &canonical_proj, &p1_scene, &p1_export_path)
        .expect("export offscreen parity PNG for page 1");
    let offscreen_p1_bytes = fs::read(&p1_export_path).expect("read exported parity PNG");
    let offscreen_p1 = decode_png_bytes(&offscreen_p1_bytes).expect("decode exported parity PNG");
    let p1_parity =
        compare_rgba_images(&live_p1_crop, &offscreen_p1).expect("compare page 1 live vs offscreen");
    assert!(
        p1_parity.max_channel_delta <= 2 || p1_parity.psnr_db >= 45.0,
        "H-5 render parity failed on page-1: max_delta={}/255, psnr={:.2} dB (dims {}x{})",
        p1_parity.max_channel_delta,
        p1_parity.psnr_db,
        crop_w,
        crop_h
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&p1_stderr)
            .expect("expected Rune frame-budget summary in p1 stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Static viewport EN had frames > 8.33 ms:\n{p1_stderr}");
    }

    // --- Run 2: Scripted Slide Strip switch to Page 2 (`en`) + H-5 parity + golden ---
    let switch_p2_script = tmp.path().join("switch_p2.json");
    fs::write(
        &switch_p2_script,
        r#"[{"t": 0.06, "type": "tap", "key": "slide-card-page-2", "hold": 0.02}]"#,
    )
    .expect("write switch_p2 script");

    let p2_en_snap = tmp.path().join("u4a_p2_en.png");
    let p2_en_tree_path = tmp.path().join("u4a_p2_en.json");
    let p2_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            switch_p2_script.to_str().expect("p2 script"),
            "--snap",
            p2_en_snap.to_str().expect("p2 snap"),
            "--tree",
            p2_en_tree_path.to_str().expect("p2 tree"),
            "--fps",
            "120",
            "--at",
            "0.25",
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
        ])
        .output()
        .expect("run zonda-ui switch page 2");
    let p2_stderr = String::from_utf8_lossy(&p2_out.stderr);
    assert!(
        p2_out.status.success(),
        "zonda-ui switch page 2 failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&p2_out.stdout),
        p2_stderr
    );

    let p2_tree: Value =
        serde_json::from_str(&fs::read_to_string(&p2_en_tree_path).expect("read p2 tree"))
            .expect("parse p2 tree");
    assert_eq!(
        p2_tree["warnings"],
        Value::Array(vec![]),
        "page-2 switch tree must have zero warnings, got: {}",
        p2_tree["warnings"]
    );
    assert_eq!(
        find_element(&p2_tree, "slide-card-page-2")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "tapping slide-card-page-2 must select page-2"
    );

    let p2_img = image::open(&p2_en_snap).expect("open p2 snap");
    let (live_p2_crop, crop2_w, crop2_h) =
        crop_live_viewport_from_snapshot(&p2_img, &p2_tree, 2.0, 320, 240);
    let diff_p1_p2 =
        compare_rgba_images(&live_p1_crop, &live_p2_crop).expect("compare page 1 vs page 2");
    assert!(
        diff_p1_p2.max_channel_delta > 40,
        "switching from page-1 to page-2 must visibly redraw the GPU viewport (delta={})",
        diff_p1_p2.max_channel_delta
    );

    // H-5 parity check for Page 2 as well
    let mut p2_scene = eval_pages[1].clone();
    p2_scene.output_width = crop2_w;
    p2_scene.output_height = crop2_h;
    let p2_export_path = canonical_proj.join("exports").join("h5_parity_p2.png");
    let _ = offscreen_gpu
        .export_scene_png(&mut offscreen_renderer, &canonical_proj, &p2_scene, &p2_export_path)
        .expect("export offscreen parity PNG for page 2");
    let offscreen_p2 =
        decode_png_bytes(&fs::read(&p2_export_path).expect("read p2 parity png")).expect("decode");
    let p2_parity =
        compare_rgba_images(&live_p2_crop, &offscreen_p2).expect("compare page 2 live vs offscreen");
    assert!(
        p2_parity.max_channel_delta <= 2 || p2_parity.psnr_db >= 45.0,
        "H-5 render parity failed on page-2: max_delta={}/255, psnr={:.2} dB",
        p2_parity.max_channel_delta,
        p2_parity.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&p2_stderr)
            .expect("expected Rune frame-budget summary in p2 stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Slide switch EN had frames > 8.33 ms:\n{p2_stderr}");
    }

    // --- Run 3: Spanish (`es`) locale on multi-page static Composition + golden ---
    let es_snap = tmp.path().join("u4a_p1_es.png");
    let es_tree_path = tmp.path().join("u4a_p1_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.2",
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
            "es",
        ])
        .output()
        .expect("run zonda-ui static viewport es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui static viewport es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree: Value =
        serde_json::from_str(&fs::read_to_string(&es_tree_path).expect("read es tree"))
            .expect("parse es tree");
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "static viewport es tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t.contains("TIRA DE DIAPOSITIVAS")),
        "es tree must localize Slide Strip heading, got: {es_texts:?}"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Añadir página")),
        "es tree must localize Add Page button"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Estática · t = 0")),
        "es tree must localize static badge"
    );
    assert!(
        es_texts.iter().any(|t| t.contains("Página 1 / 3")),
        "es tree must localize page position pill"
    );

    let es_img = image::open(&es_snap).expect("open es snap");

    // Verify all three snapshot goldens
    let update_goldens = std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let golden_checks = [
        ("u4a_static_viewport_en_golden.png", &p1_en_snap, &p1_img),
        ("u4a_slide_switch_page2_en_golden.png", &p2_en_snap, &p2_img),
        ("u4a_static_viewport_es_golden.png", &es_snap, &es_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if update_goldens {
            fs::copy(actual_path, &golden_path).expect("write U4a snapshot golden");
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
        let (over, total) = parse_over_budget_frames(&es_stderr)
            .expect("expected Rune frame-budget summary in es stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "Static viewport ES had frames > 8.33 ms:\n{es_stderr}");
    }

    // --- Run 4: Scripted Slide Strip Add Page + Reorder Page Transactions -> zondad ---
    let edit_pages_script = tmp.path().join("edit_pages.json");
    fs::write(
        &edit_pages_script,
        r#"[
            {"t": 0.05, "type": "tap", "key": "btn-slide-add-page", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "btn-slide-move-left", "hold": 0.02}
        ]"#,
    )
    .expect("write edit_pages script");

    let edit_tree_path = tmp.path().join("u4a_edit_pages.json");
    let edit_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            edit_pages_script.to_str().expect("edit script"),
            "--tree",
            edit_tree_path.to_str().expect("edit tree"),
            "--fps",
            "120",
            "--at",
            "0.30",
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
        ])
        .output()
        .expect("run zonda-ui slide strip add & reorder");
    assert!(
        edit_out.status.success(),
        "zonda-ui slide strip add & reorder failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&edit_out.stdout),
        String::from_utf8_lossy(&edit_out.stderr)
    );

    let edit_tree: Value =
        serde_json::from_str(&fs::read_to_string(&edit_tree_path).expect("read edit tree"))
            .expect("parse edit tree");
    assert_eq!(
        edit_tree["warnings"],
        Value::Array(vec![]),
        "slide strip edit tree must have zero warnings, got: {}",
        edit_tree["warnings"]
    );
    assert_eq!(
        find_element(&edit_tree, "slide-card-page-4")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "newly added page-4 must exist and remain selected after reorder"
    );

    // Confirm both AddPage and ReorderPage Transactions committed through zondad
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for verify");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect to live zondad");
        let snap = conn
            .snapshot(&canonical_proj)
            .await
            .expect("fetch persisted snapshot");
        assert_eq!(snap.revision, 2, "expected 2 committed Slide Strip transactions");
        let page_ids: Vec<&str> = match &snap.project.compositions["comp-carousel"].body {
            CompositionKind::Static { pages } => pages.iter().map(|p| p.id.as_str()).collect(),
            CompositionKind::Timed { .. } => panic!("expected static composition"),
        };
        assert_eq!(
            page_ids,
            vec!["page-1", "page-2", "page-4", "page-3"],
            "Slide Strip add + move-left must commit exact reordered page list through zondad"
        );
    });

    // Also verify invalid/adversarial transaction dispatch fails cleanly without crashing zondad
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect to live zondad");
        let bad_tx = Transaction::single(
            "Invalid OOB reorder",
            ProtoCommand::ReorderPage {
                composition_id: "comp-carousel".to_string(),
                page_id: "page-1".to_string(),
                to_index: 99,
            },
        )
        .expect("syntactically valid tx");
        assert!(
            conn.dispatch_tx(&canonical_proj, &bad_tx).await.is_err(),
            "out-of-bounds ReorderPage must be rejected by zondad"
        );
    });

    shutdown_test_daemon(&runtime_dir);
}
