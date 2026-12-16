use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rune::wgpu;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Project, Timeline,
    Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, RgbaImageBuffer, compare_rgba_images,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{CommandRegistryResponse, DaemonConnection};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::palette::{PaletteAction, build_palette_items};
use zonda_ui::playback::{VideoPlaybackController, WakeupSlot};
use zonda_ui::safe_zones::{
    PALETTE_CMD_TOGGLE_SAFE_ZONES_ID, PLATFORM_PRESET_EXT_NAMESPACE, SAFE_ZONE_INDICATOR_KEY,
    SAFE_ZONE_TOGGLE_BTN_KEY, SafeZoneRects, SafeZoneSource, build_guide_overlay_config,
    compute_scaled_safe_zones, format_safe_zone_indicator_label, parse_applied_preset_metadata,
    resolve_composition_safe_zones,
};
use zonda_ui::viewport::{
    MAX_VIEWPORT_ZOOM, MIN_VIEWPORT_ZOOM, ViewportCompositor,
    build_viewport_draw_params_with_zoom, fit_canvas_rect_in_slot_with_zoom,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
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

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

struct DaemonGuard(PathBuf);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        shutdown_test_daemon(&self.0);
    }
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

fn valid_preset_ext_json_for(width: u32, height: u32, aspect_ratio: &str) -> Value {
    json!({
        "preset_id": "16:9",
        "plugin_id": "zonda.builtin.platform-presets",
        "name": "Widescreen (16:9)",
        "aspect_ratio": aspect_ratio,
        "width": width,
        "height": height,
        "platforms": ["YouTube"],
        "export_defaults": {
            "format": "mp4",
            "frame_rate": { "num": 30, "den": 1 }
        },
        "safe_zones": {
            "action_safe": { "x": 0.05, "y": 0.05, "width": 0.90, "height": 0.90 },
            "title_safe": { "x": 0.10, "y": 0.10, "width": 0.80, "height": 0.80 }
        }
    })
}

fn valid_preset_ext_json() -> Value {
    valid_preset_ext_json_for(1920, 1080, "16:9")
}

fn create_timed_video_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Timed Safe Zone Cut", "2026-12-15T00:00:00Z")
            .expect("init timed project");

    let media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-reel",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import bt709 video");
    let duration = media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let width = media.width;
    let height = media.height;
    project.media.insert(media.id.clone(), media);

    let comp = Composition {
        id: "comp-timed".to_string(),
        name: "Timed Cut".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width,
                height,
                frame_rate: FrameRate::FPS_30,
                duration,
                background: ColorRgba::from_u8(24, 30, 44, 255),
                tracks: vec![Track {
                    id: "track-v1".to_string(),
                    name: "Video 1".to_string(),
                    kind: TrackKind::Video,
                    visible: true,
                    clips: vec![Clip {
                        id: "clip-1".to_string(),
                        name: "Hero Shot".to_string(),
                        media_id: "media-reel".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration,
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: (width as f32) * 0.5,
                            y: (height as f32) * 0.5,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                    }],
                }],
            },
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project.deliverables.insert(
        "deliv-video".to_string(),
        Deliverable {
            id: "deliv-video".to_string(),
            name: "Video Cut".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width,
            height,
            copy_docs: Vec::new(),
        },
    );
    project.ext.insert(
        format!("{PLATFORM_PRESET_EXT_NAMESPACE}.comp-timed"),
        valid_preset_ext_json_for(width, height, "16:9"),
    );
    save_project_dir(&canonical_dir, &project).expect("save timed project");
    (canonical_dir, project)
}

#[test]
fn adversarial_oversized_deep_and_schema_tampered_preset_ext_rejected_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) =
        init_project_in_dir(&tmp.path().join("proj"), "Bounds Test", "2026-12-15T00:00:00Z")
            .expect("init project");
    let ext_key = format!("{PLATFORM_PRESET_EXT_NAMESPACE}.comp-bounds");

    // 1. Oversized (> 64 KiB) ext payload must abort during bounded write and fail strictly.
    let mut oversized = valid_preset_ext_json();
    oversized["pad"] = json!("x".repeat(128 * 1024));
    project.ext.insert(ext_key.clone(), oversized);
    assert!(
        parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
        "oversized > 64 KiB preset ext payload must be rejected"
    );

    // 2. Shallow wide array (~200k elements) must be rejected immediately by the pre-traversal
    // node budget without amplifying stack memory.
    let wide_array = Value::Array(vec![Value::from(0); 200_000]);
    let mut wide_obj = valid_preset_ext_json();
    wide_obj["wide"] = wide_array;
    project.ext.insert(ext_key.clone(), wide_obj);
    assert!(
        parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
        "shallow wide array preset ext payload must be rejected by node budget"
    );

    // 3. Deeply nested JSON (> DEFAULT_MAX_JSON_DEPTH = 64) must be rejected before deserializing.
    // Exact boundary: 65 nested containers exceeds DEFAULT_MAX_JSON_DEPTH (64).
    let mut nested = json!(1);
    for _ in 0..65 {
        nested = json!({"next": nested});
    }
    project.ext.insert(ext_key.clone(), nested);
    assert!(
        parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
        "depth-65 preset ext payload must be rejected"
    );

    // 4. Unknown extra fields must be rejected (matches P1 deny_unknown_fields).
    let mut extra_field = valid_preset_ext_json();
    extra_field["unexpected"] = json!(true);
    project.ext.insert(ext_key.clone(), extra_field);
    assert!(
        parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
        "unknown extra field in preset ext payload must be rejected"
    );

    // 5. Empty platforms list and zero frame_rate denominator must be rejected.
    let mut empty_platforms = valid_preset_ext_json();
    empty_platforms["platforms"] = json!([]);
    project.ext.insert(ext_key.clone(), empty_platforms);
    assert!(parse_applied_preset_metadata(&project, "comp-bounds").is_err());

    let mut zero_fps = valid_preset_ext_json();
    zero_fps["export_defaults"]["frame_rate"] = json!({"num": 30, "den": 0});
    project.ext.insert(ext_key.clone(), zero_fps);
    assert!(parse_applied_preset_metadata(&project, "comp-bounds").is_err());

    // 6. Relative "." identifier, control characters (C0/DEL/C1), and Unicode Bidi overrides
    // must be rejected in preset identifiers and display text fields.
    for bad_id in [".", "..", "a/b", "a\tb", "bad\u{007F}", "bad\u{202E}"] {
        let mut bad_preset = valid_preset_ext_json();
        bad_preset["preset_id"] = json!(bad_id);
        project.ext.insert(ext_key.clone(), bad_preset);
        assert!(
            parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
            "preset_id `{bad_id:?}` must be rejected"
        );

        let mut bad_plugin = valid_preset_ext_json();
        bad_plugin["plugin_id"] = json!(bad_id);
        project.ext.insert(ext_key.clone(), bad_plugin);
        assert!(
            parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
            "plugin_id `{bad_id:?}` must be rejected"
        );
    }

    for bad_text in [
        "16:9\tspoof",
        "16:9\u{007F}",
        "16:9\u{0085}",
        "16:9\u{202E}9:61",
        "16:9\u{2066}rtl\u{2069}",
        "16:9\u{200E}",
        "16:9\u{200F}",
    ] {
        let mut bad_name = valid_preset_ext_json();
        bad_name["name"] = json!(bad_text);
        project.ext.insert(ext_key.clone(), bad_name);
        assert!(
            parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
            "name `{bad_text:?}` must be rejected"
        );

        let mut bad_aspect = valid_preset_ext_json();
        bad_aspect["aspect_ratio"] = json!(bad_text);
        project.ext.insert(ext_key.clone(), bad_aspect);
        assert!(
            parse_applied_preset_metadata(&project, "comp-bounds").is_err(),
            "aspect_ratio `{bad_text:?}` must be rejected"
        );
    }

    // 7. Localized HUD indicator label when preset is None must never hardcode "16:9".
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let en_none_label = format_safe_zone_indicator_label(&catalog, None);
    assert!(
        !en_none_label.contains("16:9") && !en_none_label.is_empty(),
        "en None preset label must not hardcode 16:9, got: {en_none_label:?}"
    );
    catalog.set_locale("es").expect("switch to es");
    let es_none_label = format_safe_zone_indicator_label(&catalog, None);
    assert!(
        !es_none_label.contains("16:9") && !es_none_label.is_empty(),
        "es None preset label must not hardcode 16:9, got: {es_none_label:?}"
    );
    assert_ne!(en_none_label, es_none_label);

    // Safe UI resolver falls back cleanly on all invalid payloads.
    let fallback = resolve_composition_safe_zones(&project, "comp-bounds", 1920, 1080)
        .expect("safe aspect fallback");
    assert_eq!(fallback.source, SafeZoneSource::InferredCanvasAspect);
    assert_eq!(fallback.aspect_ratio, "16:9");
}

#[test]
fn command_palette_gates_safe_zone_toggle_on_active_project_when_connected() {
    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let no_project_registry = CommandRegistryResponse {
        schema_version: 1,
        commands: Vec::new(),
        projects: Vec::new(),
        active_project: None,
    };
    let no_proj_items = build_palette_items(&catalog, Some(&no_project_registry), &[], None);
    assert!(
        !no_proj_items
            .iter()
            .any(|i| i.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID),
        "connected empty-workspace palette must omit ToggleSafeZones when no project is active"
    );

    let active_proj_items = build_palette_items(
        &catalog,
        Some(&no_project_registry),
        &[],
        Some(Path::new("/tmp/zonda-demo")),
    );
    let safe_item = active_proj_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID)
        .expect("connected active-project palette must include ToggleSafeZones");
    assert!(safe_item.enabled);
    assert_eq!(safe_item.action, PaletteAction::ToggleSafeZones);
}

#[test]
fn stale_applied_preset_metadata_falls_back_after_canvas_resize() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) =
        init_project_in_dir(&tmp.path().join("proj_resize"), "Resize Test", "2026-12-15T00:00:00Z")
            .expect("init project");
    let ext_key = format!("{PLATFORM_PRESET_EXT_NAMESPACE}.comp-resize");
    project.ext.insert(
        ext_key,
        valid_preset_ext_json_for(1080, 1920, "9:16"),
    );

    // Matching canvas dimensions honor the applied preset metadata.
    let matching = resolve_composition_safe_zones(&project, "comp-resize", 1080, 1920)
        .expect("resolve matching preset");
    assert_eq!(matching.source, SafeZoneSource::AppliedPreset);
    assert_eq!(matching.aspect_ratio, "9:16");
    assert_eq!((matching.width, matching.height), (1080, 1920));

    // After resizing canvas (e.g. via Command::ResizeComposition), stale ext metadata must not
    // override the composition's actual canvas dimensions.
    let resized_16_9 = resolve_composition_safe_zones(&project, "comp-resize", 1920, 1080)
        .expect("fallback on resized 16:9 canvas");
    assert_eq!(resized_16_9.source, SafeZoneSource::InferredCanvasAspect);
    assert_eq!(resized_16_9.aspect_ratio, "16:9");
    assert_eq!((resized_16_9.width, resized_16_9.height), (1920, 1080));

    let resized_square = resolve_composition_safe_zones(&project, "comp-resize", 1080, 1080)
        .expect("fallback on resized 1:1 canvas");
    assert_eq!(resized_square.source, SafeZoneSource::InferredCanvasAspect);
    assert_eq!(resized_square.aspect_ratio, "1:1");
    assert_eq!((resized_square.width, resized_square.height), (1080, 1080));
}

#[test]
fn adversarial_extreme_finite_zoom_and_rect_overflow_never_emit_non_finite_f32() {
    let slot = [0.0f32, 0.0, 400.0, 400.0];
    let zones = SafeZoneRects::standard_90_80();
    let expected_max =
        fit_canvas_rect_in_slot_with_zoom(slot, 1080, 1920, MAX_VIEWPORT_ZOOM).expect("max zoom");
    let expected_min =
        fit_canvas_rect_in_slot_with_zoom(slot, 1080, 1920, MIN_VIEWPORT_ZOOM).expect("min zoom");

    // Extreme large finite zoom values clamp to MAX_VIEWPORT_ZOOM so GPU NDC uniforms stay finite.
    for huge_zoom in [100.0_f32, 1e12_f32, 1e35_f32, 1e38_f32, f32::MAX] {
        let fit = fit_canvas_rect_in_slot_with_zoom(slot, 1080, 1920, huge_zoom)
            .expect("huge finite zoom clamps cleanly");
        assert_eq!(fit, expected_max, "zoom {huge_zoom} must clamp to MAX_VIEWPORT_ZOOM");
        assert!(fit.iter().all(|v| v.is_finite()));

        let scaled = compute_scaled_safe_zones(slot, 1080, 1920, huge_zoom, &zones)
            .expect("clamped zoom safe zones remain finite");
        assert!(scaled.action_safe_px.iter().all(|v| v.is_finite()));
        assert!(scaled.title_safe_px.iter().all(|v| v.is_finite()));

        let params = build_viewport_draw_params_with_zoom(
            slot,
            [0.0, 0.0],
            [400, 400],
            [0, 0, 400, 400],
            wgpu::TextureFormat::Rgba8Unorm,
            true,
            1.0,
            1080,
            1920,
            huge_zoom,
        )
        .expect("clamped zoom draw params remain finite");
        assert_eq!(params.rect, expected_max);
        // Verify NDC projection arithmetic (mirroring zonda-render) stays strictly finite.
        let ndc_max = ((f64::from(params.rect[0]) + f64::from(params.rect[2])) / 400.0) * 2.0 - 1.0;
        assert!((ndc_max as f32).is_finite());
    }

    // Tiny positive finite zoom values clamp to MIN_VIEWPORT_ZOOM.
    for tiny_zoom in [1e-30_f32, 1e-6_f32, 0.01_f32] {
        let fit = fit_canvas_rect_in_slot_with_zoom(slot, 1080, 1920, tiny_zoom)
            .expect("tiny positive zoom clamps cleanly");
        assert_eq!(fit, expected_min, "zoom {tiny_zoom} must clamp to MIN_VIEWPORT_ZOOM");
    }

    // Extreme finite slot coordinates that would overflow f32/NDC still return None.
    for huge_slot in [
        [f32::MAX, 0.0, f32::MAX, 100.0],
        [1e38_f32, 0.0, 1e38_f32, 100.0],
    ] {
        assert!(fit_canvas_rect_in_slot_with_zoom(huge_slot, 1080, 1920, 1.0).is_none());
        assert!(zones.action_safe.to_pixel_rect(huge_slot).is_none());
    }
}

#[test]
fn timed_video_compositor_renders_safe_zone_guides_at_exact_scaled_coordinates() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, project) = create_timed_video_project(&tmp.path().join("timed_gpu"));
    let controller = VideoPlaybackController::open_for_project(
        &proj_dir,
        &project,
        0,
        Some("deliv-video"),
        None,
        Ticks::ZERO,
        false,
        WakeupSlot::new(),
        true,
    )
    .expect("open timed video playback controller");
    let meta = controller.meta();
    let cw = meta.canvas_width;
    let ch = meta.canvas_height;
    let video_snapshot = controller.viewport_snapshot();

    let resolved = resolve_composition_safe_zones(&project, "comp-timed", cw, ch)
        .expect("resolve applied preset");
    assert_eq!(resolved.source, SafeZoneSource::AppliedPreset);
    let guides = build_guide_overlay_config(true, Some(&resolved)).expect("guides enabled");

    let gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let mut compositor = ViewportCompositor::new();
    let target_size = [400u32, 400u32];
    let slot_rect = [20.0f32, 20.0, 360.0, 360.0];
    let params = build_viewport_draw_params_with_zoom(
        slot_rect,
        [0.0, 0.0],
        target_size,
        [20, 20, 360, 360],
        wgpu::TextureFormat::Rgba8Unorm,
        true,
        1.0,
        cw,
        ch,
        1.0,
    )
    .expect("build draw params");

    let render = |comp: &mut ViewportCompositor, g: Option<&GuideOverlayConfig>| -> RgbaImageBuffer {
        let width = params.size[0];
        let height = params.size[1];
        let unpadded = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;

        let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("video safe-zone test target"),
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
            label: Some("video safe-zone readback"),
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
            let _ = comp
                .render_video_into_pass_with_guides(
                    gpu.device_key(),
                    gpu.device(),
                    gpu.queue(),
                    &mut pass,
                    &video_snapshot,
                    &params,
                    g,
                )
                .expect("render timed video with guides");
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
        rx.recv().expect("recv").expect("map");
        let mapped = slice.get_mapped_range().expect("mapped");
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height as usize {
            let start = row * (padded as usize);
            pixels.extend_from_slice(&mapped[start..start + (unpadded as usize)]);
        }
        drop(mapped);
        readback.unmap();
        RgbaImageBuffer::new(width, height, pixels).expect("rgba8")
    };

    let off = render(&mut compositor, None);
    let disabled = render(&mut compositor, Some(&GuideOverlayConfig::disabled()));
    assert_eq!(
        compare_rgba_images(&off, &disabled)
            .expect("cmp off vs disabled")
            .max_channel_delta,
        0
    );

    let on = render(&mut compositor, Some(&guides));
    let scaled =
        compute_scaled_safe_zones(slot_rect, cw, ch, 1.0, &resolved.safe_zones).expect("scaled");
    let cy = (scaled.canvas_rect[1] + scaled.canvas_rect[3] * 0.5) as u32;
    let ax = (scaled.action_safe_px[0] + 0.5).floor() as u32;
    let tx = (scaled.title_safe_px[0] + 0.5).floor() as u32;
    let bg_action = pixel_at(&off, ax, cy);
    let bg_title = pixel_at(&off, tx, cy);
    let px_action = pixel_at(&on, ax, cy);
    let px_title = pixel_at(&on, tx, cy);
    assert_ne!(px_action, bg_action, "video action-safe border must render");
    assert_ne!(px_title, bg_title, "video title-safe border must render");
    assert_ne!(
        px_action, px_title,
        "video action-safe and title-safe colors must be visually distinct"
    );
}

#[test]
fn headless_video_viewport_safe_zones_have_zero_warnings_in_chat_first_and_editor_first() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let _daemon_guard = DaemonGuard(runtime_dir.clone());
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let (canonical_proj, mut proj) = create_timed_video_project(&projects_dir.join("TimedCut"));
    // Exercise a maximum-length 32-byte aspect_ratio label in narrow chat-first panes to verify
    // `.truncate()` prevents overflow warnings.
    if let Some(ext) = proj
        .ext
        .get_mut(&format!("{PLATFORM_PRESET_EXT_NAMESPACE}.comp-timed"))
    {
        ext["aspect_ratio"] = json!("12345678901234567890123456789012");
        save_project_dir(&canonical_proj, &proj).expect("save long aspect project");
    }

    let script_path = tmp.path().join("toggle_video_safe_zones.json");
    fs::write(
        &script_path,
        format!(
            r#"[{{"t": 0.06, "type": "tap", "key": "{SAFE_ZONE_TOGGLE_BTN_KEY}", "hold": 0.02}}]"#
        ),
    )
    .expect("write script");

    for (layout, locale) in [
        ("chat-first", "en"),
        ("chat-first", "es"),
        ("editor-first", "en"),
    ] {
        let tree_path = tmp.path().join(format!("video_safe_{layout}_{locale}.json"));
        let out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .args([
                "--script",
                script_path.to_str().expect("script str"),
                "--tree",
                tree_path.to_str().expect("tree str"),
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
                layout,
                "--locale",
                locale,
            ])
            .output()
            .expect("run headless video safe zones");
        assert!(
            out.status.success(),
            "headless video safe zones ({layout}/{locale}) failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let tree: Value =
            serde_json::from_str(&fs::read_to_string(&tree_path).expect("read tree"))
                .expect("parse tree");
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "video safe zones ({layout}/{locale}) must have zero Rune layout warnings, got: {}",
            tree["warnings"]
        );
        assert_eq!(
            find_element(&tree, SAFE_ZONE_TOGGLE_BTN_KEY)
                .and_then(|e| e.get("itemSelected"))
                .and_then(Value::as_bool),
            Some(true),
            "video safe-zone toggle must be active ({layout}/{locale})"
        );
        assert!(
            find_element(&tree, SAFE_ZONE_INDICATOR_KEY).is_some(),
            "video safe-zone indicator must be visible ({layout}/{locale})"
        );
        let label_w = find_element(&tree, "viewport-safe-zone-preset-label")
            .and_then(|e| e.get("rect"))
            .and_then(|r| r.get(2))
            .and_then(Value::as_f64)
            .expect("preset label width");
        assert!(
            label_w <= 200.0,
            "32-byte aspect_ratio label must be width-capped in {layout}/{locale}, got {label_w}"
        );
    }
}
