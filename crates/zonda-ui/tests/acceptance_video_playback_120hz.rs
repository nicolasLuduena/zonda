use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use image::GenericImageView;
use rune::wgpu;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Project, Timeline,
    Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_media::{
    ImportOptions, Mp4EncodeConfig, open_project_h264_mp4_encoder, smart_media_import,
};
use zonda_render::{OffscreenGpu, RgbaImageBuffer, compare_rgba_images};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::playback::{
    VideoPlaybackController, ViewRebuildCounter, WakeupSlot, format_timecode,
};
use zonda_ui::viewport::{
    ViewportCompositor, build_viewport_draw_params, fit_canvas_rect_in_slot,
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
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

/// Creates a deterministic timed video Project using `tests/fixtures/v1_bt709_quads.mp4`
/// (128x96 H.264 `YUV420P`, 30 fps, 1.0 s).
fn create_timed_video_project(project_dir: &Path, src_mp4: &Path, fps: FrameRate) -> Project {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Studio Reel", "2026-12-15T00:00:00Z")
            .expect("init timed video project");

    let media = smart_media_import(
        &canonical_dir,
        src_mp4,
        "media-reel",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import video via smart_media_import");
    let duration = media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let width = media.width;
    let height = media.height;
    project.media.insert(media.id.clone(), media);

    let comp = Composition {
        id: "comp-reel".to_string(),
        name: "Launch Cut".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width,
                height,
                frame_rate: fps,
                duration,
                background: ColorRgba::from_u8(16, 18, 22, 255),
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
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width,
            height,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save timed video project");
    project
}

/// Encodes a deterministic 60fps H.264 `YUV420P` clip (`128x96`, `frame_count` frames) where
/// every frame has a distinct solid/gradient RGB signature.
fn encode_60fps_h264_clip(project_dir: &Path, name: &str, frame_count: u64) -> PathBuf {
    let width = 128u32;
    let height = 96u32;
    let cfg = Mp4EncodeConfig {
        width,
        height,
        frame_rate: FrameRate::FPS_60,
        total_frames: frame_count,
        crf: Mp4EncodeConfig::DEFAULT_CRF,
        audio: None,
    };
    let mut encoder = open_project_h264_mp4_encoder(project_dir, name, cfg, None)
        .expect("open 60fps H.264 encoder");
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for idx in 0..frame_count {
        let r = ((idx.saturating_mul(8)) % 256) as u8;
        let g = (255_u64.saturating_sub(idx.saturating_mul(7) % 256)) as u8;
        let b = ((idx.saturating_mul(11) + 40) % 256) as u8;
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
        encoder
            .encode_rgba_frame(&rgba, idx)
            .expect("encode 60fps frame");
    }
    let summary = encoder.finish().expect("finish 60fps mp4");
    summary.output_path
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

fn element_text(tree: &Value, key: &str) -> String {
    find_element(tree, key)
        .and_then(|e| e.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected text on element `{key}` in tree JSON"))
        .to_string()
}

fn tree_view_rebuilds(tree: &Value) -> u64 {
    let desc = find_element(tree, "zonda-shell-root")
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .expect("expected description with view_rebuilds counter on zonda-shell-root");
    ViewRebuildCounter::parse_tree_marker(desc)
        .unwrap_or_else(|| panic!("invalid view_rebuilds description `{desc}`"))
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
    assert!(
        fw >= 64 && fh >= 48,
        "fitted video viewport rect too small: {fitted:?}"
    );

    let rgba = snap.to_rgba8();
    let mut pixels = Vec::with_capacity((fw * fh * 4) as usize);
    for y in fy..(fy + fh) {
        for x in fx..(fx + fw) {
            let px = rgba.get_pixel(x, y);
            pixels.extend_from_slice(&px.0);
        }
    }
    let cropped = RgbaImageBuffer::new(fw, fh, pixels).expect("cropped video viewport buffer");
    (cropped, fw, fh)
}

#[test]
fn adversarial_layer_firewall_zero_rune_outside_zonda_ui_and_no_engine_in_ui() {
    let root = repo_root();

    for crate_name in [
        "zonda-time",
        "zonda-doc",
        "zonda-engine",
        "zonda-render",
        "zonda-media",
        "zonda-proto",
        "zonda-plugin",
        "zonda-acp",
        "zondad",
        "zonda",
    ] {
        let cargo_toml =
            fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
                .expect("read Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "{crate_name}/Cargo.toml must have zero rune dependencies (ADR-0001)"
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
    for required in ["zonda-media", "zonda-render", "zonda-doc", "zonda-proto"] {
        assert!(
            ui_dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(required)),
            "zonda-ui must link `{required}` in-process"
        );
    }
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !ui_dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must NEVER depend on `{forbidden}` (ADR-0001)"
        );
    }

    let playback_rs = fs::read_to_string(root.join("crates/zonda-ui/src/playback.rs"))
        .expect("read playback.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !playback_rs.contains(forbidden),
            "playback.rs must not reference `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !playback_rs.contains(&forbidden),
            "playback.rs must not contain `{forbidden}`"
        );
    }
}

#[test]
fn fluent_video_playback_and_transport_keys_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let plain_keys = [
        "pane-canvas-video-title",
        "pane-canvas-video-subtitle",
        "viewport-video-aria-label",
        "transport-play",
        "transport-pause",
        "transport-play-tooltip",
        "transport-pause-tooltip",
        "transport-reset",
        "transport-reset-tooltip",
        "transport-status-playing",
        "transport-status-paused",
        "video-transport-heading",
        "video-playhead-track-label",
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

    let mut fps_args = FluentArgs::new();
    fps_args.set("fps", "60");
    let en_fps = catalog.lookup_args("viewport-video-fps-badge", &fps_args);
    assert_eq!(en_fps, "60 fps · YUV420P");
    let en_tel = catalog.lookup_args("video-hud-telemetry-badge", &fps_args);
    assert_eq!(en_tel, "120Hz · 60 fps");

    let mut frame_args = FluentArgs::new();
    frame_args.set("frame", "0015");
    let en_frame = catalog.lookup_args("video-hud-frame-badge", &frame_args);
    assert_eq!(en_frame, "YUV420P · Frame 0015");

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

    let es_fps = catalog.lookup_args("viewport-video-fps-badge", &fps_args);
    assert_eq!(es_fps, "60 cps · YUV420P");
    let es_tel = catalog.lookup_args("video-hud-telemetry-badge", &fps_args);
    assert_eq!(es_tel, "120Hz · 60 cps");
    let es_frame = catalog.lookup_args("video-hud-frame-badge", &frame_args);
    assert_eq!(es_frame, "YUV420P · Fotograma 0015");
}

#[test]
fn compositor_yuv420p_zero_redundant_uploads_between_60fps_frames_at_120hz_and_animating_state() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch_proj_dir = tmp.path().join("encoder_proj");
    let (canonical_scratch, _) =
        init_project_in_dir(&scratch_proj_dir, "Enc", "2026-12-15T00:00:00Z")
            .expect("init encoder scratch project");
    let clip_60fps = encode_60fps_h264_clip(&canonical_scratch, "clip_60fps.mp4", 30);

    let proj_dir = tmp.path().join("timed_60fps");
    let project = create_timed_video_project(&proj_dir, &clip_60fps, FrameRate::FPS_60);
    let canonical_proj = fs::canonicalize(&proj_dir).expect("canonical project");

    let wakeup_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wakeup_count);
    let wakeup_slot = WakeupSlot::new();
    wakeup_slot.set(Box::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    let mut controller = VideoPlaybackController::open_for_project(
        &canonical_proj,
        &project,
        0,
        Some("deliv-reel"),
        None,
        Ticks::ZERO,
        false,
        wakeup_slot,
        true,
    )
    .expect("open timed video playback controller");

    assert!(!controller.is_playing());
    assert!(
        wakeup_count.load(Ordering::SeqCst) >= 1,
        "opaque Box<dyn Fn() + Send + Sync> wakeup callback must fire on initial frame decode"
    );

    let gpu = OffscreenGpu::new().expect("init offscreen wgpu device");
    let mut compositor = ViewportCompositor::new();
    let tex_iso = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("u4c video isolated rgba16f target"),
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

    let params_iso = build_viewport_draw_params(
        [40.0, 20.0, 256.0, 192.0],
        [20.0, 10.0],
        [320, 240],
        [20, 10, 256, 192],
        wgpu::TextureFormat::Rgba16Float,
        true,
        1.0,
        128,
        96,
    )
    .expect("valid isolated video draw params");

    let render_once = |comp: &mut ViewportCompositor, snap: &zonda_ui::playback::ActiveVideoViewportSnapshot| -> bool {
        let mut enc = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let uploaded = {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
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
            comp.render_video_into_pass(
                gpu.device_key(),
                gpu.device(),
                gpu.queue(),
                &mut pass,
                snap,
                &params_iso,
            )
            .expect("render YUV420P video frame into isolated pass")
        };
        gpu.queue().submit(Some(enc.finish()));
        uploaded
    };

    // 1. Paused initial frame: uploads frame 0 once, animating() == false, repeated tick uploads 0 times.
    let snap0 = controller.viewport_snapshot();
    assert!(render_once(&mut compositor, &snap0));
    assert!(!compositor.is_animating(), "paused compositor must not animate");
    assert!(compositor.yuv_pipeline_cached_for(wgpu::TextureFormat::Rgba16Float));

    assert!(
        !render_once(&mut compositor, &snap0),
        "repeated render while paused must perform zero redundant GPU uploads"
    );

    // 2. Play for 60 consecutive 120Hz ticks across the 0.5s 60fps clip (= 30 video frames).
    controller.play();
    let mut uploads_during_60_ticks = 0u64;
    let mut skipped_during_60_ticks = 0u64;
    for tick_idx in 0..60_u64 {
        let t = (tick_idx as f64) / 120.0;
        assert!(controller.tick(&project, t));
        let snap = controller.viewport_snapshot();
        if render_once(&mut compositor, &snap) {
            uploads_during_60_ticks += 1;
        } else {
            skipped_during_60_ticks += 1;
        }
        assert!(
            compositor.is_animating(),
            "compositor must report animating() == true while playing"
        );
    }

    // Frame 0 was already uploaded before play(); frames 1..30 = 29 new video frames across 60 ticks.
    assert_eq!(
        uploads_during_60_ticks, 29,
        "60 ticks at 120Hz over 30-frame 60fps clip must upload exactly 29 newly-arrived frames"
    );
    assert_eq!(
        skipped_during_60_ticks, 31,
        "repeated 120Hz ticks between identical 60fps frames must perform zero redundant GPU uploads"
    );

    let stats = controller.telemetry().snapshot();
    assert_eq!(stats.gpu_upload_count, 30);
    assert!(stats.skipped_upload_ticks >= 32);

    // Confirm recycled 3-buffer handoff pool stayed bounded and recycled buffers.
    let handoff = controller
        .viewport_snapshot()
        .video_source
        .expect("video source")
        .handoff;
    let h_stats = handoff.stats();
    assert!(
        h_stats.recycled_count >= 1,
        "triple-buffer FrameHandoff must recycle buffers during playback"
    );
    assert!(h_stats.pool_len <= 3);

    // 3. Pause and settle: animating() returns false immediately.
    controller.pause();
    let paused_snap = controller.viewport_snapshot();
    assert!(!render_once(&mut compositor, &paused_snap));
    assert!(
        !compositor.is_animating(),
        "Compositor::animating() must return false once paused and settled"
    );

    // 4. release_gpu() drops all GPU handles cleanly.
    compositor.release_gpu_resources();
    assert!(!compositor.has_gpu_resources());
    assert_eq!(compositor.device_key(), None);
    assert_eq!(compositor.uploaded_video_seq(), 0);
    assert!(!compositor.is_animating());

    assert_eq!(format_timecode(Ticks::ZERO), "00:00:00.000");
}

#[test]
fn headless_rune_120hz_video_playback_live_hud_zero_rebuilds_en_es_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("VideoStudio");

    let _project = create_timed_video_project(&project_dir, &fixture_bt709_mp4(), FrameRate::FPS_30);
    let canonical_proj = fs::canonicalize(&project_dir).expect("canonical project");

    // --- Run 1: Paused initial frame (`en`, Editor-First) + golden + idle animating == false ---
    let paused_en_snap = tmp.path().join("u4c_video_paused_en.png");
    let paused_en_tree_path = tmp.path().join("u4c_video_paused_en.json");
    let paused_en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            paused_en_snap.to_str().expect("paused en snap"),
            "--tree",
            paused_en_tree_path.to_str().expect("paused en tree"),
            "--fps",
            "120",
            "--at",
            "0.15",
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
        .expect("run zonda-ui paused video en");
    let paused_en_stderr = String::from_utf8_lossy(&paused_en_out.stderr);
    assert!(
        paused_en_out.status.success(),
        "zonda-ui paused video en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&paused_en_out.stdout),
        paused_en_stderr
    );

    let paused_en_tree: Value = serde_json::from_str(
        &fs::read_to_string(&paused_en_tree_path).expect("read paused en tree"),
    )
    .expect("parse paused en tree");
    assert_eq!(
        paused_en_tree["warnings"],
        Value::Array(vec![]),
        "paused video en tree must have zero warnings, got: {}",
        paused_en_tree["warnings"]
    );
    assert_eq!(
        paused_en_tree["animating"],
        Value::Bool(false),
        "paused video viewport must settle with animating == false"
    );
    for expected_key in [
        "canvas-gpu-viewport",
        "video-hud-status",
        "video-hud-frame-badge",
        "video-hud-timecode",
        "video-hud-telemetry",
        "slot-video-transport",
        "btn-transport-play-pause",
        "btn-transport-reset",
        "video-playhead-track",
        "video-playhead-fill",
        "video-playhead-needle",
    ] {
        assert!(
            find_element(&paused_en_tree, expected_key).is_some(),
            "expected key `{expected_key}` in timed video viewport tree"
        );
    }
    assert_eq!(element_text(&paused_en_tree, "video-hud-status"), "PAUSED");
    assert_eq!(
        element_text(&paused_en_tree, "video-hud-timecode"),
        "00:00:00.000"
    );
    assert_eq!(
        element_text(&paused_en_tree, "video-hud-frame-badge"),
        "YUV420P · Frame 0000"
    );
    assert!(tree_view_rebuilds(&paused_en_tree) >= 1);

    let paused_en_img = image::open(&paused_en_snap).expect("open paused en snap");
    let (paused_crop, _, _) =
        crop_live_viewport_from_snapshot(&paused_en_img, &paused_en_tree, 2.0, 128, 96);

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&paused_en_stderr)
            .expect("expected Rune frame-budget summary in paused en stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Paused video viewport EN had frames > 8.33 ms:\n{paused_en_stderr}"
        );
    }

    // --- Run 2: Scripted Play -> 72 consecutive 120fps playback frames -> Pause ---
    // Proves:
    //  1) Play tap increments view_rebuilds by 1 (counter is genuinely wired)
    //  2) Across 72 consecutive playback frames (t=0.12 -> t=0.42 -> t=0.72, >= 60 frames),
    //     view_rebuilds stays STRICTLY CONSTANT (0 UI rebuilds!) while LiveText timecode,
    //     frame badge, and Live<T> playhead fill/needle advance smoothly
    //  3) Pause tap stops playback and settles with animating == false
    let play_pause_script = tmp.path().join("play_pause.json");
    fs::write(
        &play_pause_script,
        r#"[
            {"t": 0.05, "type": "tap", "key": "btn-transport-play-pause", "hold": 0.02},
            {"t": 0.75, "type": "tap", "key": "btn-transport-play-pause", "hold": 0.02}
        ]"#,
    )
    .expect("write play_pause script");

    let script_tree_base = tmp.path().join("u4c_playback_script.json");
    let script_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            play_pause_script.to_str().expect("script"),
            "--tree",
            script_tree_base.to_str().expect("tree base"),
            "--tree-at",
            "0.02,0.12,0.42,0.72",
            "--fps",
            "120",
            "--at",
            "0.85",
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
        .expect("run zonda-ui scripted playback");
    let script_stderr = String::from_utf8_lossy(&script_out.stderr);
    assert!(
        script_out.status.success(),
        "zonda-ui scripted playback failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&script_out.stdout),
        script_stderr
    );

    let read_tree = |p: PathBuf| -> Value {
        let v: Value =
            serde_json::from_str(&fs::read_to_string(&p).unwrap_or_else(|e| {
                panic!("failed to read {}: {e}", p.display())
            }))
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

    let t0_paused = read_tree(tmp.path().join("u4c_playback_script.0.json"));
    let t1_playing = read_tree(tmp.path().join("u4c_playback_script.1.json"));
    let t2_playing = read_tree(tmp.path().join("u4c_playback_script.2.json"));
    let t3_playing = read_tree(tmp.path().join("u4c_playback_script.3.json"));
    let t4_settled_paused = read_tree(script_tree_base);

    let r0 = tree_view_rebuilds(&t0_paused);
    let r1 = tree_view_rebuilds(&t1_playing);
    let r2 = tree_view_rebuilds(&t2_playing);
    let r3 = tree_view_rebuilds(&t3_playing);
    let r4 = tree_view_rebuilds(&t4_settled_paused);

    assert_eq!(t0_paused["animating"], Value::Bool(false));
    assert_eq!(element_text(&t0_paused, "video-hud-status"), "PAUSED");
    assert_eq!(element_text(&t1_playing, "video-hud-status"), "PLAYING");
    assert_eq!(element_text(&t2_playing, "video-hud-status"), "PLAYING");
    assert_eq!(element_text(&t3_playing, "video-hud-status"), "PLAYING");
    assert_eq!(
        element_text(&t4_settled_paused, "video-hud-status"),
        "PAUSED"
    );
    assert_eq!(
        t4_settled_paused["animating"],
        Value::Bool(false),
        "after tapping Pause and settling, animating must return to false"
    );

    // Observable rebuild counter (M-7):
    // Play tap caused an intentional rebuild (r1 > r0), then across 72 consecutive playback frames
    // (0.12s -> 0.42s -> 0.72s at 120fps) view_rebuilds stayed STRICTLY CONSTANT (0 rebuilds!).
    assert!(
        r1 > r0,
        "Play button tap must increment view_rebuilds counter (r0={r0}, r1={r1})"
    );
    assert_eq!(
        r2, r1,
        "view() must NOT rebuild during 120Hz playback (r1={r1}, r2={r2})"
    );
    assert_eq!(
        r3, r1,
        "view() must stay strictly constant across 72 >= 60 consecutive playback frames (r1={r1}, r3={r3})"
    );
    assert!(
        r4 > r3,
        "Pause button tap must increment view_rebuilds counter (r3={r3}, r4={r4})"
    );

    // Verify LiveText timecode & frame badge updated without rebuilding view():
    let tc1 = element_text(&t1_playing, "video-hud-timecode");
    let tc2 = element_text(&t2_playing, "video-hud-timecode");
    let tc3 = element_text(&t3_playing, "video-hud-timecode");
    assert!(
        tc1 < tc2 && tc2 < tc3,
        "LiveText timecode must advance during playback: {tc1} -> {tc2} -> {tc3}"
    );
    let fb1 = element_text(&t1_playing, "video-hud-frame-badge");
    let fb2 = element_text(&t2_playing, "video-hud-frame-badge");
    let fb3 = element_text(&t3_playing, "video-hud-frame-badge");
    assert!(
        fb1 < fb2 && fb2 < fb3,
        "LiveText frame badge must advance during playback: {fb1} -> {fb2} -> {fb3}"
    );

    // Verify Live<T> playhead fill width (`live_w_frac`) & needle position (`live_offset`) moved!
    let fill_w1 = element_rect(&t1_playing, "video-playhead-fill")[2];
    let fill_w2 = element_rect(&t2_playing, "video-playhead-fill")[2];
    let fill_w3 = element_rect(&t3_playing, "video-playhead-fill")[2];
    assert!(
        fill_w1 < fill_w2 && fill_w2 < fill_w3,
        "Live<f32> playhead fill width must grow during playback: {fill_w1} -> {fill_w2} -> {fill_w3}"
    );
    let needle_x1 = element_rect(&t1_playing, "video-playhead-needle")[0];
    let needle_x2 = element_rect(&t2_playing, "video-playhead-needle")[0];
    let needle_x3 = element_rect(&t3_playing, "video-playhead-needle")[0];
    assert!(
        needle_x1 < needle_x2 && needle_x2 < needle_x3,
        "Live<[f32; 2]> playhead needle must advance during playback: {needle_x1} -> {needle_x2} -> {needle_x3}"
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&script_stderr)
            .expect("expected Rune frame-budget summary in scripted playback stderr");
        assert!(total >= 60);
        assert_eq!(
            over, 0,
            "120fps scripted video playback had frames > 8.33 ms:\n{script_stderr}"
        );
    }

    // --- Run 3: Active playing snapshot at t = 0.55s (`--autoplay`, EN) + visible frame advance ---
    let playing_en_snap = tmp.path().join("u4c_video_playing_en.png");
    let playing_en_tree_path = tmp.path().join("u4c_video_playing_en.json");
    let playing_en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            playing_en_snap.to_str().expect("playing en snap"),
            "--tree",
            playing_en_tree_path.to_str().expect("playing en tree"),
            "--tree-at",
            "0.05",
            "--fps",
            "120",
            "--at",
            "0.55",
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
            "--autoplay",
        ])
        .output()
        .expect("run zonda-ui autoplay en");
    let playing_en_stderr = String::from_utf8_lossy(&playing_en_out.stderr);
    assert!(
        playing_en_out.status.success(),
        "zonda-ui autoplay en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&playing_en_out.stdout),
        playing_en_stderr
    );

    let playing_early_tree = read_tree(tmp.path().join("u4c_video_playing_en.0.json"));
    let playing_en_tree = read_tree(playing_en_tree_path);
    assert_eq!(
        tree_view_rebuilds(&playing_early_tree),
        tree_view_rebuilds(&playing_en_tree),
        "autoplay run must perform 0 view() rebuilds across 60 consecutive playback frames (0.05s -> 0.55s)"
    );
    assert_eq!(element_text(&playing_en_tree, "video-hud-status"), "PLAYING");

    let playing_en_img = image::open(&playing_en_snap).expect("open playing en snap");
    let (playing_crop, _, _) =
        crop_live_viewport_from_snapshot(&playing_en_img, &playing_en_tree, 2.0, 128, 96);
    let video_diff =
        compare_rgba_images(&paused_crop, &playing_crop).expect("compare frame 0 vs t=0.55s");
    assert!(
        video_diff.max_channel_delta > 40,
        "decoded H.264 YUV420P video viewport at t=0.55s must visibly differ from frame 0 (delta={})",
        video_diff.max_channel_delta
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&playing_en_stderr)
            .expect("expected Rune frame-budget summary in playing en stderr");
        assert!(total >= 60);
        assert_eq!(
            over, 0,
            "Autoplay 120fps video viewport EN had frames > 8.33 ms:\n{playing_en_stderr}"
        );
    }

    // --- Run 4: Spanish (`es`) locale paused video viewport + localized HUD & transport ---
    let paused_es_snap = tmp.path().join("u4c_video_paused_es.png");
    let paused_es_tree_path = tmp.path().join("u4c_video_paused_es.json");
    let paused_es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            paused_es_snap.to_str().expect("paused es snap"),
            "--tree",
            paused_es_tree_path.to_str().expect("paused es tree"),
            "--fps",
            "120",
            "--at",
            "0.15",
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
        .expect("run zonda-ui paused video es");
    let paused_es_stderr = String::from_utf8_lossy(&paused_es_out.stderr);
    assert!(
        paused_es_out.status.success(),
        "zonda-ui paused video es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&paused_es_out.stdout),
        paused_es_stderr
    );

    let paused_es_tree = read_tree(paused_es_tree_path);
    assert_eq!(paused_es_tree["animating"], Value::Bool(false));
    assert_eq!(element_text(&paused_es_tree, "video-hud-status"), "PAUSADO");
    assert_eq!(
        element_text(&paused_es_tree, "video-hud-frame-badge"),
        "YUV420P · Fotograma 0000"
    );

    let mut es_texts = Vec::new();
    collect_tree_strings(&paused_es_tree, &mut es_texts);
    for expected in [
        "Visor de vídeo y transporte",
        "TRANSPORTE Y CABEZAL",
        "Reproducir",
        "Inicio",
    ] {
        assert!(
            es_texts.iter().any(|t| t.contains(expected)),
            "es tree must localize `{expected}`, got: {es_texts:?}"
        );
    }

    let paused_es_img = image::open(&paused_es_snap).expect("open paused es snap");

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all three U4c snapshot goldens ---
    let golden_checks = [
        ("u4c_video_paused_en_golden.png", &paused_en_snap, &paused_en_img),
        (
            "u4c_video_playing_en_golden.png",
            &playing_en_snap,
            &playing_en_img,
        ),
        ("u4c_video_paused_es_golden.png", &paused_es_snap, &paused_es_img),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write updated U4c golden");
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
        let (over, total) = parse_over_budget_frames(&paused_es_stderr)
            .expect("expected Rune frame-budget summary in paused es stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "Paused video viewport ES had frames > 8.33 ms:\n{paused_es_stderr}"
        );
    }

    shutdown_test_daemon(&runtime_dir);
}
