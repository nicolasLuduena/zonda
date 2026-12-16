use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rune::wgpu;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind, Page,
    Project, Transform2D, eval_static_composition_pages, import_image_copy, init_project_in_dir,
    save_project_dir,
};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, RgbaImageBuffer, SceneRenderer, ViewportDrawParams,
    compare_rgba_images, encode_png_bytes,
};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::palette::{
    PaletteAction, PaletteState, build_palette_items, filter_palette_items,
};
use zonda_ui::safe_zones::{
    NormalizedSafeRect, PALETTE_CMD_TOGGLE_SAFE_ZONES_ID, PLATFORM_PRESET_EXT_NAMESPACE,
    ResolvedSafeZonePreset, SAFE_ZONE_INDICATOR_KEY, SAFE_ZONE_TOGGLE_BTN_KEY, SafeZoneError,
    SafeZoneRects, SafeZoneSource, build_guide_overlay_config, compute_scaled_safe_zones,
    infer_preset_from_dimensions, parse_applied_preset_metadata, preset_ext_key,
    resolve_composition_safe_zones,
};
use zonda_ui::viewport::{
    ActiveStaticCanvas, ViewportCompositor, ViewportHost, build_viewport_draw_params_with_zoom,
    evaluate_active_static_canvas, fit_canvas_rect_in_slot, fit_canvas_rect_in_slot_with_zoom,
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

#[allow(clippy::too_many_arguments)]
fn p1_preset_ext_json(
    preset_id: &str,
    name: &str,
    aspect_ratio: &str,
    width: u32,
    height: u32,
    platforms: &[&str],
    action_safe: [f32; 4],
    title_safe: [f32; 4],
) -> Value {
    json!({
        "preset_id": preset_id,
        "plugin_id": "zonda.builtin.platform_presets",
        "name": name,
        "aspect_ratio": aspect_ratio,
        "width": width,
        "height": height,
        "platforms": platforms,
        "export_defaults": {
            "format": "png",
            "frame_rate": { "num": 30, "den": 1 }
        },
        "safe_zones": {
            "action_safe": {
                "x": action_safe[0],
                "y": action_safe[1],
                "width": action_safe[2],
                "height": action_safe[3]
            },
            "title_safe": {
                "x": title_safe[0],
                "y": title_safe[1],
                "width": title_safe[2],
                "height": title_safe[3]
            }
        }
    })
}

fn make_solid_project_for_dimensions(
    project_dir: &Path,
    comp_id: &str,
    width: u32,
    height: u32,
    ext_preset: Option<Value>,
) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Reel Cut", "2026-12-15T00:00:00Z")
            .expect("init project");
    let comp = Composition {
        id: comp_id.to_string(),
        name: "Social Reel".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Frame 1".to_string(),
                width,
                height,
                background: ColorRgba::from_u8(26, 30, 42, 255),
                layers: Vec::new(),
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-social".to_string(),
        Deliverable {
            id: "deliv-social".to_string(),
            name: "Social Cut".to_string(),
            composition_id: comp_id.to_string(),
            format: ExportFormat::Png,
            width,
            height,
            copy_docs: Vec::new(),
        },
    );
    if let Some(val) = ext_preset {
        let key = format!("{PLATFORM_PRESET_EXT_NAMESPACE}.{comp_id}");
        project.ext.insert(key, val);
    }
    save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

fn make_gradient_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 90) / width.max(1) + 24) as u8;
            let g = ((y * 70) / height.max(1) + 32) as u8;
            let b = 64u8;
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("gradient buffer");
    encode_png_bytes(&buf).expect("encode gradient png")
}

fn create_p1_9_16_project_with_artwork(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Reel Cut", "2026-12-15T00:00:00Z")
            .expect("init 9:16 project");

    let src_img = scratch_dir.join("backdrop_vertical.png");
    fs::write(&src_img, make_gradient_png_bytes(180, 320)).expect("write vertical backdrop");
    let media = import_image_copy(&canonical_dir, &src_img, "media-backdrop", None)
        .expect("import vertical backdrop");
    project.media.insert(media.id.clone(), media);

    let comp = Composition {
        id: "comp-social".to_string(),
        name: "Vertical Reel".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Cover".to_string(),
                width: 1080,
                height: 1920,
                background: ColorRgba::from_u8(20, 24, 34, 255),
                layers: vec![Layer {
                    id: "layer-backdrop".to_string(),
                    name: "Backdrop".to_string(),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: 540.0,
                        y: 960.0,
                        scale_x: 4.5,
                        scale_y: 4.5,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Image {
                        media_id: "media-backdrop".to_string(),
                    },
                }],
            }],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel 9:16".to_string(),
            composition_id: "comp-social".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1920,
            copy_docs: Vec::new(),
        },
    );
    project.ext.insert(
        format!("{PLATFORM_PRESET_EXT_NAMESPACE}.comp-social"),
        p1_preset_ext_json(
            "9:16",
            "Vertical Video (9:16)",
            "9:16",
            1080,
            1920,
            &["TikTok", "Instagram Reels", "YouTube Shorts"],
            [0.05, 0.05, 0.90, 0.90],
            [0.10, 0.10, 0.80, 0.80],
        ),
    );
    save_project_dir(&canonical_dir, &project).expect("save 9:16 project");
    (canonical_dir, project)
}

fn pixel_at(img: &RgbaImageBuffer, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
    [
        img.pixels[idx],
        img.pixels[idx + 1],
        img.pixels[idx + 2],
        img.pixels[idx + 3],
    ]
}

fn render_compositor_to_rgba8(
    gpu: &OffscreenGpu,
    compositor: &mut ViewportCompositor,
    active: &ActiveStaticCanvas,
    params: &ViewportDrawParams,
    guides: Option<&GuideOverlayConfig>,
) -> RgbaImageBuffer {
    assert_eq!(params.format, wgpu::TextureFormat::Rgba8Unorm);
    let width = params.size[0];
    let height = params.size[1];
    let unpadded = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded = unpadded.div_ceil(align) * align;

    let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("safe-zone compositor test target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("safe-zone compositor readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
            .render_scene_into_pass_with_guides(
                gpu.device_key(),
                gpu.device(),
                gpu.queue(),
                &mut pass,
                active,
                params,
                guides,
            )
            .expect("render scene via ViewportCompositor with guides");
    }

    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue().submit(Some(enc.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .expect("readback channel")
        .expect("map readback buffer");
    let mapped = slice.get_mapped_range().expect("mapped readback view");

    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height as usize {
        let start = row * (padded as usize);
        pixels.extend_from_slice(&mapped[start..start + (unpadded as usize)]);
    }
    drop(mapped);
    readback.unmap();

    RgbaImageBuffer::new(width, height, pixels).expect("rgba8 buffer")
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
    assert!(fw >= 48 && fh >= 48, "fitted viewport rect too small: {fitted:?}");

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
fn preset_ext_parsing_and_guide_config_matches_all_four_p1_presets_and_custom_zones() {
    let tmp = TempDir::new().expect("tempdir");
    let p1_specs = [
        ("9:16", "Vertical Video (9:16)", 1080u32, 1920u32),
        ("4:5", "Feed Portrait (4:5)", 1080u32, 1350u32),
        ("1:1", "Square Feed (1:1)", 1080u32, 1080u32),
        ("16:9", "Widescreen (16:9)", 1920u32, 1080u32),
    ];

    for (idx, (preset_id, name, w, h)) in p1_specs.iter().enumerate() {
        let comp_id = format!("comp-p1-{idx}");
        assert_eq!(
            preset_ext_key(&comp_id).expect("valid ext key"),
            format!("{PLATFORM_PRESET_EXT_NAMESPACE}.{comp_id}")
        );

        let ext_val = p1_preset_ext_json(
            preset_id,
            name,
            preset_id,
            *w,
            *h,
            &["Instagram Feed"],
            [0.05, 0.05, 0.90, 0.90],
            [0.10, 0.10, 0.80, 0.80],
        );
        let (_, project) = make_solid_project_for_dimensions(
            &tmp.path().join(format!("proj_{idx}")),
            &comp_id,
            *w,
            *h,
            Some(ext_val),
        );

        let parsed = parse_applied_preset_metadata(&project, &comp_id)
            .expect("parse valid P1 preset ext")
            .expect("preset present");
        assert_eq!(parsed.preset_id, *preset_id);
        assert_eq!(parsed.name.as_deref(), Some(*name));
        assert_eq!(parsed.aspect_ratio, *preset_id);
        assert_eq!(parsed.width, *w);
        assert_eq!(parsed.height, *h);
        assert_eq!(parsed.source, SafeZoneSource::AppliedPreset);
        assert_eq!(parsed.safe_zones, SafeZoneRects::standard_90_80());

        // Guides disabled -> None
        assert!(build_guide_overlay_config(false, Some(&parsed)).is_none());
        assert!(build_guide_overlay_config(true, None).is_none());

        // Guides enabled -> GuideOverlayConfig with exact 90% action-safe & 80% title-safe
        let cfg = build_guide_overlay_config(true, Some(&parsed))
            .expect("enabled GuideOverlayConfig");
        assert!(cfg.enabled);
        assert_eq!(cfg.rects.len(), 2);
        assert!((cfg.rects[0].x - 0.05).abs() < 1e-6);
        assert!((cfg.rects[0].y - 0.05).abs() < 1e-6);
        assert!((cfg.rects[0].width - 0.90).abs() < 1e-6);
        assert!((cfg.rects[0].height - 0.90).abs() < 1e-6);
        assert!((cfg.rects[1].x - 0.10).abs() < 1e-6);
        assert!((cfg.rects[1].y - 0.10).abs() < 1e-6);
        assert!((cfg.rects[1].width - 0.80).abs() < 1e-6);
        assert!((cfg.rects[1].height - 0.80).abs() < 1e-6);
        assert_ne!(
            cfg.rects[0].color, cfg.rects[1].color,
            "action-safe and title-safe overlays must have distinct colors"
        );
    }

    // Custom plugin-defined asymmetric safe zones must be preserved verbatim.
    let custom_action = [0.04, 0.08, 0.92, 0.78];
    let custom_title = [0.08, 0.12, 0.84, 0.68];
    let (_, custom_proj) = make_solid_project_for_dimensions(
        &tmp.path().join("proj_custom"),
        "comp-custom",
        1080,
        1920,
        Some(p1_preset_ext_json(
            "tiktok-custom",
            "TikTok Custom UI Safe",
            "9:16",
            1080,
            1920,
            &["TikTok"],
            custom_action,
            custom_title,
        )),
    );
    let custom_parsed = parse_applied_preset_metadata(&custom_proj, "comp-custom")
        .expect("parse custom preset")
        .expect("custom preset present");
    assert_eq!(custom_parsed.source, SafeZoneSource::AppliedPreset);
    assert_eq!(custom_parsed.safe_zones.action_safe.as_array(), custom_action);
    assert_eq!(custom_parsed.safe_zones.title_safe.as_array(), custom_title);

    // Fallback inference when Project.ext has no preset metadata
    let (_, no_ext_proj) = make_solid_project_for_dimensions(
        &tmp.path().join("proj_no_ext"),
        "comp-plain",
        1080,
        1350,
        None,
    );
    assert_eq!(
        parse_applied_preset_metadata(&no_ext_proj, "comp-plain").expect("no error when absent"),
        None
    );
    let inferred = resolve_composition_safe_zones(&no_ext_proj, "comp-plain", 1080, 1350)
        .expect("infer safe zones from canvas dimensions");
    assert_eq!(inferred.source, SafeZoneSource::InferredCanvasAspect);
    assert_eq!(inferred.aspect_ratio, "4:5");
    assert_eq!(inferred.safe_zones, SafeZoneRects::standard_90_80());

    for (w, h, expected_aspect) in [
        (1080, 1920, "9:16"),
        (1080, 1350, "4:5"),
        (1080, 1080, "1:1"),
        (1920, 1080, "16:9"),
        (320, 240, "4:3"),
    ] {
        let inf = infer_preset_from_dimensions(w, h).expect("infer aspect");
        assert_eq!(inf.aspect_ratio, expected_aspect);
        assert_eq!(inf.source, SafeZoneSource::InferredCanvasAspect);
        assert_eq!(inf.safe_zones, SafeZoneRects::standard_90_80());
    }
    assert!(infer_preset_from_dimensions(0, 1080).is_none());
    assert!(infer_preset_from_dimensions(1080, 0).is_none());
}

#[test]
fn safe_zone_scaling_math_and_gpu_compositor_rendering_across_p1_aspects_and_zooms() {
    // 1. Verify backwards-compatible ViewportHost default implementations
    struct MinimalHost;
    impl ViewportHost for MinimalHost {
        fn active_static_canvas(&self) -> Option<&ActiveStaticCanvas> {
            None
        }
    }
    let minimal = MinimalHost;
    assert_eq!(minimal.active_guide_overlay(), None);
    assert!((minimal.viewport_zoom() - 1.0).abs() < 1e-6);

    // 2. Pure scaling math across all 4 P1 aspect ratios, slot shapes, and zoom factors
    let p1_dims = [
        ("9:16", 1080u32, 1920u32),
        ("4:5", 1080u32, 1350u32),
        ("1:1", 1080u32, 1080u32),
        ("16:9", 1920u32, 1080u32),
    ];
    let slots = [
        [40.0f32, 20.0, 640.0, 400.0],
        [10.0, 30.0, 320.0, 560.0],
        [0.0, 0.0, 400.0, 400.0],
    ];
    let zooms = [0.5f32, 1.0, 1.5, 2.0];
    let std_zones = SafeZoneRects::standard_90_80();

    for (label, cw, ch) in p1_dims {
        let expected_aspect = f64::from(cw) / f64::from(ch);
        for slot in slots {
            let base_fit = fit_canvas_rect_in_slot(slot, cw, ch).expect("base fit");
            let zoom1_fit =
                fit_canvas_rect_in_slot_with_zoom(slot, cw, ch, 1.0).expect("zoom 1.0 fit");
            assert_eq!(
                base_fit, zoom1_fit,
                "zoom 1.0 fit must match fit_canvas_rect_in_slot for {label}"
            );

            let slot_cx = f64::from(slot[0]) + f64::from(slot[2]) * 0.5;
            let slot_cy = f64::from(slot[1]) + f64::from(slot[3]) * 0.5;

            for zoom in zooms {
                let scaled = compute_scaled_safe_zones(slot, cw, ch, zoom, &std_zones)
                    .expect("compute scaled safe zones");
                let [rx, ry, rw, rh] = scaled.canvas_rect;

                // Preserves P1 aspect ratio within 1px integer floor rounding
                let actual_aspect = f64::from(rw) / f64::from(rh);
                let aspect_err = (actual_aspect - expected_aspect).abs();
                assert!(
                    aspect_err < 0.02,
                    "aspect ratio mismatch for {label} at zoom {zoom}: got {actual_aspect:.4}, expected {expected_aspect:.4}"
                );

                // Scales linearly with zoom relative to 1.0 fit
                let expected_w = f64::from(base_fit[2]) * f64::from(zoom);
                assert!(
                    (f64::from(rw) - expected_w).abs() <= 2.5,
                    "zoom width scaling mismatch for {label} at zoom {zoom}: got {rw}, expected ~{expected_w}"
                );

                // Remains centered in the viewport slot
                let rect_cx = f64::from(rx) + f64::from(rw) * 0.5;
                let rect_cy = f64::from(ry) + f64::from(rh) * 0.5;
                assert!(
                    (rect_cx - slot_cx).abs() <= 1.0 && (rect_cy - slot_cy).abs() <= 1.0,
                    "zoomed canvas must stay centered in slot for {label} at zoom {zoom}"
                );

                // Exact 90% action-safe and 80% title-safe pixel coordinates
                let expected_action = [rx + 0.05 * rw, ry + 0.05 * rh, 0.90 * rw, 0.90 * rh];
                let expected_title = [rx + 0.10 * rw, ry + 0.10 * rh, 0.80 * rw, 0.80 * rh];
                for i in 0..4 {
                    assert!(
                        (scaled.action_safe_px[i] - expected_action[i]).abs() < 1e-3,
                        "action_safe_px[{i}] mismatch for {label} at zoom {zoom}"
                    );
                    assert!(
                        (scaled.title_safe_px[i] - expected_title[i]).abs() < 1e-3,
                        "title_safe_px[{i}] mismatch for {label} at zoom {zoom}"
                    );
                }
            }
        }
    }

    // 3. GPU render verification via ViewportCompositor + OffscreenGpu for all 4 P1 presets + zoom 0.5 & 1.5
    let tmp = TempDir::new().expect("tempdir");
    let gpu = OffscreenGpu::new().expect("init offscreen wgpu");
    let mut compositor = ViewportCompositor::new();
    let target_size = [400u32, 400u32];
    let slot_rect = [20.0f32, 20.0, 360.0, 360.0];
    let scissor = [20u32, 20, 360, 360];

    for (idx, (preset_id, cw, ch)) in p1_dims.iter().enumerate() {
        let comp_id = format!("comp-gpu-{idx}");
        let (proj_dir, project) = make_solid_project_for_dimensions(
            &tmp.path().join(format!("gpu_proj_{idx}")),
            &comp_id,
            *cw,
            *ch,
            Some(p1_preset_ext_json(
                preset_id,
                preset_id,
                preset_id,
                *cw,
                *ch,
                &["YouTube"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            )),
        );
        let active = evaluate_active_static_canvas(
            &proj_dir,
            &project,
            0,
            Some("deliv-social"),
            None,
            Some("page-1"),
        )
        .expect("evaluate static canvas");
        let resolved = resolve_composition_safe_zones(&project, &comp_id, *cw, *ch)
            .expect("resolve safe zones");
        let guide_cfg =
            build_guide_overlay_config(true, Some(&resolved)).expect("enabled guide config");

        let params = build_viewport_draw_params_with_zoom(
            slot_rect,
            [0.0, 0.0],
            target_size,
            scissor,
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            1.0,
            *cw,
            *ch,
            1.0,
        )
        .expect("build draw params zoom 1.0");

        let off_img = render_compositor_to_rgba8(&gpu, &mut compositor, &active, &params, None);
        let disabled_img = render_compositor_to_rgba8(
            &gpu,
            &mut compositor,
            &active,
            &params,
            Some(&GuideOverlayConfig::disabled()),
        );
        assert_eq!(
            compare_rgba_images(&off_img, &disabled_img)
                .expect("compare off vs disabled")
                .max_channel_delta,
            0,
            "guides disabled must be bit-for-bit identical to guides off for {preset_id}"
        );

        let on_img =
            render_compositor_to_rgba8(&gpu, &mut compositor, &active, &params, Some(&guide_cfg));
        let diff = compare_rgba_images(&off_img, &on_img).expect("compare off vs on");
        assert!(
            diff.max_channel_delta > 40,
            "guides ON must visibly render over canvas for {preset_id} (delta={})",
            diff.max_channel_delta
        );

        let scaled = compute_scaled_safe_zones(slot_rect, *cw, *ch, 1.0, &resolved.safe_zones)
            .expect("scaled zones");
        let center_x = (scaled.canvas_rect[0] + scaled.canvas_rect[2] * 0.5) as u32;
        let center_y = (scaled.canvas_rect[1] + scaled.canvas_rect[3] * 0.5) as u32;
        let bg_px = pixel_at(&off_img, center_x, center_y);

        // Center pixel stays untouched background
        assert_eq!(
            pixel_at(&on_img, center_x, center_y),
            bg_px,
            "canvas center must remain unmodified for {preset_id}"
        );
        // Outside scissor stays transparent clear
        assert_eq!(pixel_at(&on_img, 5, 200), [0, 0, 0, 0]);

        // Exact scaled action-safe (90%) and title-safe (80%) edge pixels
        let action_x = (scaled.action_safe_px[0] + 0.5).floor() as u32;
        let action_y = (scaled.action_safe_px[1] + 0.5).floor() as u32;
        let title_x = (scaled.title_safe_px[0] + 0.5).floor() as u32;
        let title_y = (scaled.title_safe_px[1] + 0.5).floor() as u32;

        let action_left_px = pixel_at(&on_img, action_x, center_y);
        let action_top_px = pixel_at(&on_img, center_x, action_y);
        let title_left_px = pixel_at(&on_img, title_x, center_y);
        let title_top_px = pixel_at(&on_img, center_x, title_y);

        assert_ne!(
            action_left_px, bg_px,
            "action-safe left border missing at ({action_x}, {center_y}) for {preset_id}"
        );
        assert_ne!(
            action_top_px, bg_px,
            "action-safe top border missing at ({center_x}, {action_y}) for {preset_id}"
        );
        assert_ne!(
            title_left_px, bg_px,
            "title-safe left border missing at ({title_x}, {center_y}) for {preset_id}"
        );
        assert_ne!(
            title_top_px, bg_px,
            "title-safe top border missing at ({center_x}, {title_y}) for {preset_id}"
        );
        assert_ne!(
            action_left_px, title_left_px,
            "action-safe and title-safe colors must be visually distinct for {preset_id}"
        );
    }

    // 4. Verify zoomed GPU rendering: 0.5x on 16:9 and 1.5x (scissor-clipped vertically) on 9:16
    let (proj_16_9_dir, proj_16_9) = make_solid_project_for_dimensions(
        &tmp.path().join("gpu_zoom_half"),
        "comp-zoom-half",
        1920,
        1080,
        None,
    );
    let active_16_9 = evaluate_active_static_canvas(
        &proj_16_9_dir,
        &proj_16_9,
        0,
        Some("deliv-social"),
        None,
        Some("page-1"),
    )
    .expect("eval 16:9");
    let res_16_9 = resolve_composition_safe_zones(&proj_16_9, "comp-zoom-half", 1920, 1080)
        .expect("resolve 16:9");
    let cfg_16_9 = build_guide_overlay_config(true, Some(&res_16_9)).expect("cfg 16:9");
    let params_half = build_viewport_draw_params_with_zoom(
        slot_rect,
        [0.0, 0.0],
        target_size,
        scissor,
        wgpu::TextureFormat::Rgba8Unorm,
        true,
        1.0,
        1920,
        1080,
        0.5,
    )
    .expect("params zoom 0.5");
    let img_half_off =
        render_compositor_to_rgba8(&gpu, &mut compositor, &active_16_9, &params_half, None);
    let img_half_on = render_compositor_to_rgba8(
        &gpu,
        &mut compositor,
        &active_16_9,
        &params_half,
        Some(&cfg_16_9),
    );
    let scaled_half =
        compute_scaled_safe_zones(slot_rect, 1920, 1080, 0.5, &res_16_9.safe_zones).expect("half");
    let cx_h = (scaled_half.canvas_rect[0] + scaled_half.canvas_rect[2] * 0.5) as u32;
    let cy_h = (scaled_half.canvas_rect[1] + scaled_half.canvas_rect[3] * 0.5) as u32;
    let bg_h = pixel_at(&img_half_off, cx_h, cy_h);
    let ax_h = (scaled_half.action_safe_px[0] + 0.5).floor() as u32;
    let tx_h = (scaled_half.title_safe_px[0] + 0.5).floor() as u32;
    assert_ne!(pixel_at(&img_half_on, ax_h, cy_h), bg_h);
    assert_ne!(pixel_at(&img_half_on, tx_h, cy_h), bg_h);
    assert_ne!(
        pixel_at(&img_half_on, ax_h, cy_h),
        pixel_at(&img_half_on, tx_h, cy_h)
    );

    let (proj_9_16_dir, proj_9_16) = make_solid_project_for_dimensions(
        &tmp.path().join("gpu_zoom_15"),
        "comp-zoom-15",
        1080,
        1920,
        None,
    );
    let active_9_16 = evaluate_active_static_canvas(
        &proj_9_16_dir,
        &proj_9_16,
        0,
        Some("deliv-social"),
        None,
        Some("page-1"),
    )
    .expect("eval 9:16");
    let res_9_16 = resolve_composition_safe_zones(&proj_9_16, "comp-zoom-15", 1080, 1920)
        .expect("resolve 9:16");
    let cfg_9_16 = build_guide_overlay_config(true, Some(&res_9_16)).expect("cfg 9:16");
    let params_15 = build_viewport_draw_params_with_zoom(
        slot_rect,
        [0.0, 0.0],
        target_size,
        scissor,
        wgpu::TextureFormat::Rgba8Unorm,
        true,
        1.0,
        1080,
        1920,
        1.5,
    )
    .expect("params zoom 1.5");
    let img_15_off =
        render_compositor_to_rgba8(&gpu, &mut compositor, &active_9_16, &params_15, None);
    let img_15_on = render_compositor_to_rgba8(
        &gpu,
        &mut compositor,
        &active_9_16,
        &params_15,
        Some(&cfg_9_16),
    );
    let scaled_15 =
        compute_scaled_safe_zones(slot_rect, 1080, 1920, 1.5, &res_9_16.safe_zones).expect("1.5x");
    let ax_15 = (scaled_15.action_safe_px[0] + 0.5).floor() as u32;
    let tx_15 = (scaled_15.title_safe_px[0] + 0.5).floor() as u32;
    let bg_15 = pixel_at(&img_15_off, 200, 200);
    assert_ne!(
        pixel_at(&img_15_on, ax_15, 200),
        bg_15,
        "1.5x zoomed action-safe left edge must align at x={ax_15}"
    );
    assert_ne!(
        pixel_at(&img_15_on, tx_15, 200),
        bg_15,
        "1.5x zoomed title-safe left edge must align at x={tx_15}"
    );
    assert_ne!(
        pixel_at(&img_15_on, ax_15, 200),
        pixel_at(&img_15_on, tx_15, 200)
    );
    // Scissor clipping at top/bottom outside [20, 380] must remain transparent clear
    assert_eq!(pixel_at(&img_15_on, 200, 5), [0, 0, 0, 0]);
    assert_eq!(pixel_at(&img_15_on, 200, 395), [0, 0, 0, 0]);
}

#[test]
fn command_palette_includes_localized_toggle_safe_zones_action_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let en_items = build_palette_items(&catalog, None, &[], None);
    let en_safe = en_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID)
        .expect("en palette must include view.toggle_safe_zones");
    assert_eq!(en_safe.action, PaletteAction::ToggleSafeZones);
    assert!(en_safe.enabled);
    assert!(!en_safe.title.is_empty() && !en_safe.title.starts_with("cmd-"));
    assert!(!en_safe.category.is_empty() && !en_safe.category.starts_with("cmd-"));

    let en_matches = filter_palette_items(&en_items, "safe zone");
    assert!(
        en_matches
            .first()
            .is_some_and(|m| m.item.action == PaletteAction::ToggleSafeZones),
        "English query `safe zone` must rank ToggleSafeZones first, got: {en_matches:?}"
    );

    let mut state = PaletteState::new();
    state.open(en_items.clone());
    state.set_query("safe zone");
    assert_eq!(
        state.confirm_selected(),
        Some(PaletteAction::ToggleSafeZones)
    );
    assert!(!state.is_open());

    // Spanish localization & fuzzy search
    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(&catalog, None, &[], None);
    let es_safe = es_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID)
        .expect("es palette must include view.toggle_safe_zones");
    assert_eq!(es_safe.action, PaletteAction::ToggleSafeZones);
    assert_ne!(
        en_safe.title, es_safe.title,
        "ToggleSafeZones palette title must localize between en and es"
    );
    assert_ne!(
        en_safe.category, es_safe.category,
        "View palette category must localize between en and es"
    );

    let es_matches = filter_palette_items(&es_items, "zona segura");
    assert!(
        es_matches
            .first()
            .is_some_and(|m| m.item.action == PaletteAction::ToggleSafeZones),
        "Spanish query `zona segura` must rank ToggleSafeZones first, got: {es_matches:?}"
    );

    // Generic 3rd BCP-47 locale falls back cleanly to en without panicking
    let mut pt_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        ("pt-BR", "locale-display-name = Português (Brasil)\n"),
    ])
    .expect("build 3-locale catalog");
    pt_catalog.set_locale("pt-BR").expect("set pt-BR");
    let pt_items = build_palette_items(&pt_catalog, None, &[], None);
    let pt_safe = pt_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID)
        .expect("pt-BR fallback must still expose ToggleSafeZones");
    assert_eq!(pt_safe.title, en_safe.title);
}

#[test]
fn fluent_safe_zone_keys_localized_in_en_es_and_generic_bcp47_fallback() {
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");

    let plain_keys = [
        "cmd-category-view",
        "cmd-view-toggle-safe-zones-title",
        "viewport-safe-zones-toggle",
        "viewport-safe-zones-toggle-tooltip",
        "viewport-safe-zones-toggle-aria",
        "viewport-safe-zones-action-label",
        "viewport-safe-zones-title-label",
    ];

    let mut en_values = Vec::new();
    for key in plain_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing en Fluent translation for `{key}`"
        );
        assert!(
            !val.contains('\u{2068}') && !val.contains('\u{2069}'),
            "en `{key}` leaked bidi isolate marks: {val:?}"
        );
        en_values.push((key, val));
    }

    let mut preset_args = FluentArgs::new();
    preset_args.set("preset", "9:16");
    let en_indicator = catalog.lookup_args("viewport-safe-zones-indicator", &preset_args);
    assert!(
        en_indicator.contains("9:16") && en_indicator != "viewport-safe-zones-indicator",
        "expected interpolated en indicator containing 9:16, got `{en_indicator}`"
    );
    assert!(!en_indicator.contains('\u{2068}') && !en_indicator.contains('\u{2069}'));

    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in en_values {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != key,
            "missing es Fluent translation for `{key}`"
        );
        assert!(
            !es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'),
            "es `{key}` leaked bidi isolate marks: {es_val:?}"
        );
        assert_ne!(
            en_val, es_val,
            "Fluent key `{key}` must differ between en and es (both were `{en_val}`)"
        );
    }

    let es_indicator = catalog.lookup_args("viewport-safe-zones-indicator", &preset_args);
    assert!(
        es_indicator.contains("9:16") && es_indicator != en_indicator,
        "es indicator must interpolate 9:16 and localize from en, got `{es_indicator}`"
    );
    assert!(!es_indicator.contains('\u{2068}') && !es_indicator.contains('\u{2069}'));

    // Generic 3rd BCP-47 locale override + fallback
    let mut fr_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        (
            "fr",
            "viewport-safe-zones-toggle = Zones sûres\nlocale-display-name = Français\n",
        ),
    ])
    .expect("build fr catalog");
    fr_catalog.set_locale("fr").expect("set fr");
    assert_eq!(fr_catalog.lookup("viewport-safe-zones-toggle"), "Zones sûres");
    assert_ne!(
        fr_catalog.lookup("viewport-safe-zones-action-label"),
        "viewport-safe-zones-action-label"
    );

    // Threat-model & ADR-0001 boundary check on safe_zones.rs
    let safe_zones_rs = fs::read_to_string(repo_root().join("crates/zonda-ui/src/safe_zones.rs"))
        .expect("read safe_zones.rs");
    for forbidden in ["zonda_plugin", "zonda_engine", "zondad"] {
        assert!(
            !safe_zones_rs.contains(forbidden),
            "safe_zones.rs must not depend on `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !safe_zones_rs.contains(&forbidden),
            "safe_zones.rs must not define hardcoded `{forbidden}`"
        );
    }
}

#[test]
fn adversarial_malformed_preset_ext_and_invalid_zoom_or_slot_rejected_safely() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Traversal / malformed composition_ids rejected strictly
    for bad_comp_id in [
        "",
        "../escape",
        "dir/comp",
        "dir\\comp",
        "bad comp",
        ".leading",
        "trailing.",
        "comp\0nul",
    ] {
        let res = preset_ext_key(bad_comp_id);
        assert!(
            matches!(res, Err(SafeZoneError::InvalidCompositionId { .. })),
            "invalid composition_id `{bad_comp_id:?}` must return InvalidCompositionId, got: {res:?}"
        );
    }

    // 2. Malformed/tampered Project.ext payloads rejected by strict parser, safely inferred by UI resolver
    let bad_payloads: [(&str, Value); 11] = [
        ("not_an_object", json!("tampered")),
        ("missing_fields", json!({ "preset_id": "9:16" })),
        (
            "action_oob_x",
            p1_preset_ext_json(
                "9:16",
                "Tampered",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [0.60, 0.05, 0.50, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
        (
            "title_oob_y",
            p1_preset_ext_json(
                "9:16",
                "Tampered",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.90, 0.80, 0.20],
            ),
        ),
        (
            "negative_origin",
            p1_preset_ext_json(
                "9:16",
                "Tampered",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [-0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
        (
            "zero_width",
            p1_preset_ext_json(
                "9:16",
                "Tampered",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.0, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
        (
            "negative_height",
            p1_preset_ext_json(
                "9:16",
                "Tampered",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, -0.50],
            ),
        ),
        (
            "nan_string_coord",
            json!({
                "preset_id": "9:16",
                "plugin_id": "zonda.builtin.platform_presets",
                "name": "Tampered NaN",
                "aspect_ratio": "9:16",
                "width": 1080,
                "height": 1920,
                "safe_zones": {
                    "action_safe": { "x": "NaN", "y": 0.05, "width": 0.90, "height": 0.90 },
                    "title_safe": { "x": 0.10, "y": 0.10, "width": 0.80, "height": 0.80 }
                }
            }),
        ),
        (
            "nul_byte_preset_id",
            p1_preset_ext_json(
                "9:16\0evil",
                "Tampered Nul",
                "9:16",
                1080,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
        (
            "nul_byte_aspect",
            p1_preset_ext_json(
                "9:16",
                "Tampered Aspect",
                "9:16\0bad",
                1080,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
        (
            "zero_dimensions",
            p1_preset_ext_json(
                "9:16",
                "Tampered Zero",
                "9:16",
                0,
                1920,
                &["TikTok"],
                [0.05, 0.05, 0.90, 0.90],
                [0.10, 0.10, 0.80, 0.80],
            ),
        ),
    ];

    for (case_name, payload) in bad_payloads {
        let (_, project) = make_solid_project_for_dimensions(
            &tmp.path().join(format!("adv_{case_name}")),
            "comp-adv",
            1080,
            1920,
            Some(payload),
        );
        assert!(
            parse_applied_preset_metadata(&project, "comp-adv").is_err(),
            "strict parser must reject tampered payload `{case_name}`"
        );

        // UI resolver must never panic and must safely fall back to valid inferred 9:16 safe zones
        let fallback = resolve_composition_safe_zones(&project, "comp-adv", 1080, 1920)
            .expect("safe fallback on tampered metadata");
        assert_eq!(fallback.source, SafeZoneSource::InferredCanvasAspect);
        assert_eq!(fallback.aspect_ratio, "9:16");
        assert_eq!(fallback.safe_zones, SafeZoneRects::standard_90_80());
    }

    // 3. Direct non-finite / out-of-bounds NormalizedSafeRect validation
    for bad_rect in [
        NormalizedSafeRect { x: f32::NAN, y: 0.05, width: 0.9, height: 0.9 },
        NormalizedSafeRect { x: 0.05, y: f32::INFINITY, width: 0.9, height: 0.9 },
        NormalizedSafeRect { x: 0.05, y: 0.05, width: f32::NEG_INFINITY, height: 0.9 },
        NormalizedSafeRect { x: -0.01, y: 0.05, width: 0.9, height: 0.9 },
        NormalizedSafeRect { x: 0.05, y: 0.05, width: 0.0, height: 0.9 },
        NormalizedSafeRect { x: 0.5, y: 0.05, width: 0.6, height: 0.9 },
    ] {
        assert!(bad_rect.validate().is_err());
        let bad_preset = ResolvedSafeZonePreset {
            preset_id: "tampered".to_string(),
            name: None,
            aspect_ratio: "9:16".to_string(),
            width: 1080,
            height: 1920,
            safe_zones: SafeZoneRects {
                action_safe: bad_rect,
                title_safe: SafeZoneRects::standard_90_80().title_safe,
            },
            source: SafeZoneSource::AppliedPreset,
        };
        assert!(
            build_guide_overlay_config(true, Some(&bad_preset)).is_none(),
            "build_guide_overlay_config must reject invalid safe-zone rects"
        );
    }

    // 4. Invalid viewport zoom, degenerate slots, and fully clipped scissors
    let valid_slot = [0.0f32, 0.0, 400.0, 400.0];
    let std_zones = SafeZoneRects::standard_90_80();
    for bad_zoom in [0.0f32, -0.5, -10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(
            fit_canvas_rect_in_slot_with_zoom(valid_slot, 1080, 1920, bad_zoom).is_none(),
            "invalid zoom {bad_zoom} must return None"
        );
        assert!(
            compute_scaled_safe_zones(valid_slot, 1080, 1920, bad_zoom, &std_zones).is_none(),
            "compute_scaled_safe_zones must reject invalid zoom {bad_zoom}"
        );
        assert!(
            build_viewport_draw_params_with_zoom(
                valid_slot,
                [0.0, 0.0],
                [400, 400],
                [0, 0, 400, 400],
                wgpu::TextureFormat::Rgba16Float,
                true,
                1.0,
                1080,
                1920,
                bad_zoom,
            )
            .is_none(),
            "build_viewport_draw_params_with_zoom must reject invalid zoom {bad_zoom}"
        );
    }

    for bad_slot in [
        [0.0f32, 0.0, 0.0, 400.0],
        [0.0, 0.0, -100.0, 400.0],
        [f32::NAN, 0.0, 400.0, 400.0],
        [0.0, f32::INFINITY, 400.0, 400.0],
    ] {
        assert!(compute_scaled_safe_zones(bad_slot, 1080, 1920, 1.0, &std_zones).is_none());
    }
    assert!(
        build_viewport_draw_params_with_zoom(
            valid_slot,
            [0.0, 0.0],
            [400, 400],
            [500, 0, 100, 100],
            wgpu::TextureFormat::Rgba16Float,
            true,
            1.0,
            1080,
            1920,
            1.0,
        )
        .is_none(),
        "fully clipped scissor must return None"
    );
}

#[test]
fn headless_rune_safe_zone_toolbar_toggle_palette_toggle_parity_and_es_locale_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("ReelCut");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, project) = create_p1_9_16_project_with_artwork(&project_dir, &scratch_dir);
    let eval_pages =
        eval_static_composition_pages(&project, "comp-social").expect("eval 9:16 page");
    let offscreen_gpu = OffscreenGpu::new().expect("init offscreen gpu for parity");
    let mut offscreen_renderer = SceneRenderer::new();
    let expected_guides = GuideOverlayConfig::safe_zones(
        [0.05, 0.05, 0.90, 0.90],
        [0.10, 0.10, 0.80, 0.80],
    );

    let mut catalog = I18nCatalog::bundled().expect("bundled Fluent catalog");
    let mut preset_args = FluentArgs::new();
    preset_args.set("preset", "9:16");
    let en_indicator_label = catalog.lookup_args("viewport-safe-zones-indicator", &preset_args);
    let en_action_label = catalog.lookup("viewport-safe-zones-action-label");
    let en_title_label = catalog.lookup("viewport-safe-zones-title-label");

    catalog.set_locale("es").expect("switch catalog to es");
    let es_toggle_label = catalog.lookup("viewport-safe-zones-toggle");
    let es_indicator_label = catalog.lookup_args("viewport-safe-zones-indicator", &preset_args);
    let es_action_label = catalog.lookup("viewport-safe-zones-action-label");
    let es_title_label = catalog.lookup("viewport-safe-zones-title-label");

    // --- Run 1: Baseline (guides OFF by default, en) ---
    let off_snap_path = tmp.path().join("safe_zones_off_en.png");
    let off_tree_path = tmp.path().join("safe_zones_off_en.json");
    let off_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            off_snap_path.to_str().expect("off snap"),
            "--tree",
            off_tree_path.to_str().expect("off tree"),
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
            canonical_proj.to_str().expect("project"),
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui baseline guides off");
    let off_stderr = String::from_utf8_lossy(&off_out.stderr);
    assert!(
        off_out.status.success(),
        "zonda-ui baseline failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&off_out.stdout),
        off_stderr
    );

    let off_tree: Value =
        serde_json::from_str(&fs::read_to_string(&off_tree_path).expect("read off tree"))
            .expect("parse off tree");
    assert_eq!(
        off_tree["warnings"],
        Value::Array(vec![]),
        "baseline guides-off tree must have zero warnings, got: {}",
        off_tree["warnings"]
    );
    assert!(
        find_element(&off_tree, "canvas-gpu-viewport").is_some(),
        "expected canvas-gpu-viewport in baseline tree"
    );
    let off_toggle_el = find_element(&off_tree, SAFE_ZONE_TOGGLE_BTN_KEY)
        .expect("expected viewport safe-zone toggle button in baseline tree");
    assert_ne!(
        off_toggle_el.get("itemSelected").and_then(Value::as_bool),
        Some(true),
        "safe-zone guides toggle must be OFF (unselected) by default"
    );
    assert!(
        find_element(&off_tree, SAFE_ZONE_INDICATOR_KEY).is_none(),
        "safe-zone guide indicator must be hidden when guides are OFF"
    );

    let off_img = image::open(&off_snap_path).expect("open baseline snap");
    let (live_off_crop, crop_w, crop_h) =
        crop_live_viewport_from_snapshot(&off_img, &off_tree, 2.0, 1080, 1920);
    let mut parity_scene = eval_pages[0].clone();
    parity_scene.output_width = crop_w;
    parity_scene.output_height = crop_h;
    let offscreen_off = offscreen_gpu
        .render_scene_rgba_with_guides(&mut offscreen_renderer, &canonical_proj, &parity_scene, None)
        .expect("offscreen render guides OFF");
    let off_parity =
        compare_rgba_images(&live_off_crop, &offscreen_off).expect("compare live vs offscreen OFF");
    assert!(
        off_parity.max_channel_delta <= 2 || off_parity.psnr_db >= 45.0,
        "baseline guides-OFF viewport parity failed: max_delta={}/255, psnr={:.2} dB",
        off_parity.max_channel_delta,
        off_parity.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&off_stderr)
            .expect("expected Rune frame-budget summary in off stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "baseline guides-OFF had frames > 8.33 ms:\n{off_stderr}");
    }

    // --- Run 2: Toggle ON via viewport toolbar button (`tap` on SAFE_ZONE_TOGGLE_BTN_KEY) ---
    let toggle_on_script = tmp.path().join("toggle_safe_zones_on.json");
    fs::write(
        &toggle_on_script,
        format!(
            r#"[{{"t": 0.06, "type": "tap", "key": "{SAFE_ZONE_TOGGLE_BTN_KEY}", "hold": 0.02}}]"#
        ),
    )
    .expect("write toggle_on script");

    let on_snap_path = tmp.path().join("safe_zones_on_en.png");
    let on_tree_path = tmp.path().join("safe_zones_on_en.json");
    let on_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            toggle_on_script.to_str().expect("on script"),
            "--snap",
            on_snap_path.to_str().expect("on snap"),
            "--tree",
            on_tree_path.to_str().expect("on tree"),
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
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui toggle guides ON");
    let on_stderr = String::from_utf8_lossy(&on_out.stderr);
    assert!(
        on_out.status.success(),
        "zonda-ui toggle guides ON failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&on_out.stdout),
        on_stderr
    );

    let on_tree: Value =
        serde_json::from_str(&fs::read_to_string(&on_tree_path).expect("read on tree"))
            .expect("parse on tree");
    assert_eq!(
        on_tree["warnings"],
        Value::Array(vec![]),
        "guides-ON tree must have zero warnings, got: {}",
        on_tree["warnings"]
    );
    assert_eq!(
        find_element(&on_tree, SAFE_ZONE_TOGGLE_BTN_KEY)
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "tapping safe-zone toggle button must update itemSelected to true"
    );
    assert!(
        find_element(&on_tree, SAFE_ZONE_INDICATOR_KEY).is_some(),
        "toggling guides ON must show `{SAFE_ZONE_INDICATOR_KEY}` in tree"
    );

    let mut on_texts = Vec::new();
    collect_tree_strings(&on_tree, &mut on_texts);
    assert!(
        on_texts.iter().any(|t| t.contains(&en_indicator_label)),
        "guides-ON tree must display localized en indicator `{en_indicator_label}`, got: {on_texts:?}"
    );
    assert!(
        on_texts.iter().any(|t| t.contains(&en_action_label))
            && on_texts.iter().any(|t| t.contains(&en_title_label)),
        "guides-ON tree must display localized en action/title guide labels"
    );

    let on_img = image::open(&on_snap_path).expect("open guides-ON snap");
    let (live_on_crop, on_w, on_h) =
        crop_live_viewport_from_snapshot(&on_img, &on_tree, 2.0, 1080, 1920);
    assert_eq!(
        (on_w, on_h),
        (crop_w, crop_h),
        "toggling safe-zone guides ON must not resize or shift the GPU canvas viewport"
    );
    let diff_off_vs_on =
        compare_rgba_images(&live_off_crop, &live_on_crop).expect("compare OFF vs ON viewport");
    assert!(
        diff_off_vs_on.max_channel_delta > 40,
        "toggling safe-zone guides ON must visibly draw guides over the GPU viewport (delta={})",
        diff_off_vs_on.max_channel_delta
    );

    // Live GPU viewport with guides ON must match zonda-render offscreen WITH safe-zone guides
    let mut parity_on_scene = eval_pages[0].clone();
    parity_on_scene.output_width = on_w;
    parity_on_scene.output_height = on_h;
    let offscreen_on = offscreen_gpu
        .render_scene_rgba_with_guides(
            &mut offscreen_renderer,
            &canonical_proj,
            &parity_on_scene,
            Some(&expected_guides),
        )
        .expect("offscreen render guides ON");
    let on_parity =
        compare_rgba_images(&live_on_crop, &offscreen_on).expect("compare live vs offscreen ON");
    assert!(
        on_parity.max_channel_delta <= 2 || on_parity.psnr_db >= 45.0,
        "guides-ON viewport parity vs zonda-render failed: max_delta={}/255, psnr={:.2} dB (dims {}x{})",
        on_parity.max_channel_delta,
        on_parity.psnr_db,
        on_w,
        on_h
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&on_stderr)
            .expect("expected Rune frame-budget summary in on stderr");
        assert!(total > 0);
        assert_eq!(over, 0, "guides-ON toggle had frames > 8.33 ms:\n{on_stderr}");
    }

    // --- Run 3: Toggle ON via button, then Toggle OFF via Ctrl+Shift+P Command Palette ---
    let palette_off_script = tmp.path().join("toggle_off_via_palette.json");
    fs::write(
        &palette_off_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "{SAFE_ZONE_TOGGLE_BTN_KEY}", "hold": 0.02}},
                {{"t": 0.12, "type": "key", "name": "p", "cmd": true, "shift": true}},
                {{"t": 0.18, "type": "type", "text": "safe zone", "every": 0.012}},
                {{"t": 0.34, "type": "key", "name": "Enter"}}
            ]"#
        ),
    )
    .expect("write palette_off script");

    let back_off_snap_path = tmp.path().join("safe_zones_back_off_en.png");
    let back_off_tree_path = tmp.path().join("safe_zones_back_off_en.json");
    let back_off_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            palette_off_script.to_str().expect("palette off script"),
            "--snap",
            back_off_snap_path.to_str().expect("back off snap"),
            "--tree",
            back_off_tree_path.to_str().expect("back off tree"),
            "--fps",
            "120",
            "--at",
            "0.46",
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
        .expect("run zonda-ui toggle OFF via palette");
    let back_off_stderr = String::from_utf8_lossy(&back_off_out.stderr);
    assert!(
        back_off_out.status.success(),
        "zonda-ui toggle OFF via palette failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&back_off_out.stdout),
        back_off_stderr
    );

    let back_off_tree: Value =
        serde_json::from_str(&fs::read_to_string(&back_off_tree_path).expect("read back off tree"))
            .expect("parse back off tree");
    assert_eq!(
        back_off_tree["warnings"],
        Value::Array(vec![]),
        "palette toggle-OFF tree must have zero warnings, got: {}",
        back_off_tree["warnings"]
    );
    assert!(
        find_element(&back_off_tree, "command-palette-dialog").is_none(),
        "Command Palette must close after executing ToggleSafeZones"
    );
    assert_ne!(
        find_element(&back_off_tree, SAFE_ZONE_TOGGLE_BTN_KEY)
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "executing ToggleSafeZones via Command Palette must turn guides back OFF"
    );
    assert!(
        find_element(&back_off_tree, SAFE_ZONE_INDICATOR_KEY).is_none(),
        "safe-zone guide indicator must disappear when toggled back OFF via palette"
    );

    let back_off_img = image::open(&back_off_snap_path).expect("open back-off snap");
    let (live_back_off_crop, _, _) =
        crop_live_viewport_from_snapshot(&back_off_img, &back_off_tree, 2.0, 1080, 1920);
    let restored_cmp = compare_rgba_images(&live_off_crop, &live_back_off_crop)
        .expect("compare baseline OFF vs restored OFF");
    assert!(
        restored_cmp.max_channel_delta <= 2 || restored_cmp.psnr_db >= 45.0,
        "toggling guides back OFF via Command Palette must restore guides-OFF viewport (delta={}/255, psnr={:.2} dB)",
        restored_cmp.max_channel_delta,
        restored_cmp.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&back_off_stderr)
            .expect("expected Rune frame-budget summary in back_off stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "palette toggle-OFF had frames > 8.33 ms:\n{back_off_stderr}"
        );
    }

    // --- Run 4: Spanish (`es`) locale toggled ON via Ctrl+Shift+P Command Palette ---
    let es_palette_script = tmp.path().join("toggle_on_es_palette.json");
    fs::write(
        &es_palette_script,
        r#"[
            {"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.12, "type": "type", "text": "segura", "every": 0.015},
            {"t": 0.26, "type": "key", "name": "Enter"}
        ]"#,
    )
    .expect("write es_palette script");

    let es_snap_path = tmp.path().join("safe_zones_on_es.png");
    let es_tree_path = tmp.path().join("safe_zones_on_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            es_palette_script.to_str().expect("es script"),
            "--snap",
            es_snap_path.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.38",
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
        .expect("run zonda-ui Spanish palette toggle ON");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui Spanish palette toggle ON failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree: Value =
        serde_json::from_str(&fs::read_to_string(&es_tree_path).expect("read es tree"))
            .expect("parse es tree");
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "Spanish guides-ON tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    assert_eq!(
        find_element(&es_tree, SAFE_ZONE_TOGGLE_BTN_KEY)
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true),
        "Spanish Command Palette ToggleSafeZones must turn guides ON"
    );
    assert!(
        find_element(&es_tree, SAFE_ZONE_INDICATOR_KEY).is_some(),
        "Spanish guides-ON tree must show `{SAFE_ZONE_INDICATOR_KEY}`"
    );

    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t.contains(&es_toggle_label)),
        "es tree must localize toggle button label `{es_toggle_label}`, got: {es_texts:?}"
    );
    assert!(
        es_texts.iter().any(|t| t.contains(&es_indicator_label)),
        "es tree must localize guide indicator `{es_indicator_label}`, got: {es_texts:?}"
    );
    assert!(
        es_texts.iter().any(|t| t.contains(&es_action_label))
            && es_texts.iter().any(|t| t.contains(&es_title_label)),
        "es tree must localize action/title guide labels"
    );

    let es_img = image::open(&es_snap_path).expect("open es snap");
    let (live_es_crop, es_w, es_h) =
        crop_live_viewport_from_snapshot(&es_img, &es_tree, 2.0, 1080, 1920);
    let mut parity_es_scene = eval_pages[0].clone();
    parity_es_scene.output_width = es_w;
    parity_es_scene.output_height = es_h;
    let offscreen_es_on = offscreen_gpu
        .render_scene_rgba_with_guides(
            &mut offscreen_renderer,
            &canonical_proj,
            &parity_es_scene,
            Some(&expected_guides),
        )
        .expect("offscreen render es guides ON");
    let es_parity = compare_rgba_images(&live_es_crop, &offscreen_es_on)
        .expect("compare es live vs offscreen ON");
    assert!(
        es_parity.max_channel_delta <= 2 || es_parity.psnr_db >= 45.0,
        "Spanish guides-ON viewport parity failed: max_delta={}/255, psnr={:.2} dB",
        es_parity.max_channel_delta,
        es_parity.psnr_db
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&es_stderr)
            .expect("expected Rune frame-budget summary in es stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Spanish palette toggle-ON had frames > 8.33 ms:\n{es_stderr}"
        );
    }

    shutdown_test_daemon(&runtime_dir);
}
