use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable,
    ExportFormat, Layer, LayerKind, Page, Project, Timeline, Track, TrackKind, TranscriptAsset,
    TranscriptDocument, TranscriptWord, Transform2D, import_image_copy, init_project_in_dir,
    load_project_dir, save_project_dir, save_transcript_asset, sha256_file,
};
use zonda_media::{
    ImportOptions, Mp4EncodeConfig, decode_audio_pcm_range_48k_stereo,
    open_project_h264_mp4_encoder, smart_media_import,
};
use zonda_render::{RgbaImageBuffer, compare_rgba_images, encode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{
    DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror, WsEvent,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::playback::{VideoPlaybackController, ViewRebuildCounter, WakeupSlot};
use zonda_ui::timeline::{
    build_move_clip_transaction, build_ripple_delete_clip_transaction,
    build_split_clip_transaction, build_timeline_snapshot, build_trim_clip_in_transaction,
    build_trim_clip_out_transaction, resolve_nudge_move_target,
};
use zonda_ui::timeline_cache::{
    DEFAULT_FILMSTRIP_TILES, DEFAULT_THUMB_TILE_HEIGHT, DEFAULT_THUMB_TILE_WIDTH,
    DEFAULT_WAVEFORM_BINS, TimelineCacheContentKey, TimelineCacheWorker,
    collect_composition_cache_plan, ensure_project_cache_subdir, load_or_generate_image_thumbnail,
    load_or_generate_video_filmstrip, load_or_generate_waveform_peaks, warm_timeline_media_cache,
};
use zonda_ui::viewport::fit_canvas_rect_in_slot;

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

fn make_badge_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = if (x / 16 + y / 16) % 2 == 0 {
                [56, 189, 248, 255]
            } else {
                [245, 158, 11, 255]
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("badge buffer");
    encode_png_bytes(&buf).expect("encode badge png")
}

/// Writes a deterministic 16-bit PCM mono WAV (48 kHz, 1.0 s) with a modulated 440 Hz tone.
fn write_deterministic_wav(path: &Path, duration_secs: f32) {
    let sample_rate: u32 = 48_000;
    let num_samples = (sample_rate as f32 * duration_secs) as u32;
    let data_bytes = num_samples * 2;
    let riff_size = 36 + data_bytes;

    let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..num_samples {
        let t = (i as f32) / (sample_rate as f32);
        let env = 0.25 + 0.70 * (std::f32::consts::PI * 2.0 * 2.0 * t).sin().abs();
        let sample = (std::f32::consts::PI * 2.0 * 440.0 * t).sin() * env;
        let pcm = (sample.clamp(-1.0, 1.0) * 32_000.0) as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    fs::write(path, wav).expect("write deterministic wav");
}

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
        let r = ((idx.saturating_mul(7)) % 256) as u8;
        let g = (255_u64.saturating_sub(idx.saturating_mul(5) % 256)) as u8;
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
    encoder.finish().expect("finish 60fps mp4").output_path
}

/// Creates a multi-deliverable Project containing:
/// - `deliv-timed` -> timed Composition `comp-reel` with Video, Overlay, Audio, and Captions tracks
/// - `deliv-static` -> static Composition `comp-deck` with 2 Pages
fn create_multitrack_and_static_project(
    project_dir: &Path,
    scratch_dir: &Path,
) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Campaign Studio", "2026-12-15T00:00:00Z")
            .expect("init campaign project");

    let video_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-video",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import video");

    let src_overlay = scratch_dir.join("overlay_badge.png");
    fs::write(&src_overlay, make_badge_png_bytes(64, 48)).expect("write overlay png");
    let overlay_media = import_image_copy(&canonical_dir, &src_overlay, "media-overlay", None)
        .expect("import overlay");

    let src_wav = scratch_dir.join("voiceover.wav");
    write_deterministic_wav(&src_wav, 1.0);
    let audio_media = smart_media_import(
        &canonical_dir,
        &src_wav,
        "media-audio",
        ImportOptions {
            asset_file_name: Some("voiceover.wav".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import audio wav");

    let duration = video_media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let width = video_media.width;
    let height = video_media.height;

    project.media.insert(video_media.id.clone(), video_media);
    project.media.insert(overlay_media.id.clone(), overlay_media);
    project.media.insert(audio_media.id.clone(), audio_media);

    // Register a persisted transcript for the Captions track
    let transcript_doc = TranscriptDocument {
        schema_version: 1,
        id: "tr-reel".to_string(),
        language: "en".to_string(),
        source_media_id: Some("media-audio".to_string()),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Build".to_string(),
                start: Ticks::from_millis(50).expect("50ms"),
                end: Ticks::from_millis(450).expect("450ms"),
                confidence_bps: Some(9800),
            },
            TranscriptWord {
                index: 1,
                text: "Zonda".to_string(),
                start: Ticks::from_millis(500).expect("500ms"),
                end: Ticks::from_millis(950).expect("950ms"),
                confidence_bps: Some(9900),
            },
        ],
    };
    let transcript_asset: TranscriptAsset =
        save_transcript_asset(&canonical_dir, &transcript_doc, None)
            .expect("save transcript asset");
    project
        .transcripts
        .insert(transcript_asset.id.clone(), transcript_asset);

    let timed_comp = Composition {
        id: "comp-reel".to_string(),
        name: "Launch Reel".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width,
                height,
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
                            name: "Hero Shot".to_string(),
                            media_id: "media-video".to_string(),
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
                    },
                    Track {
                        id: "track-ov1".to_string(),
                        name: "Overlay 1".to_string(),
                        kind: TrackKind::Overlay,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-ov1".to_string(),
                            name: "Brand Bug".to_string(),
                            media_id: "media-overlay".to_string(),
                            timeline_in: Ticks::from_millis(100).expect("100ms"),
                            duration: Ticks::from_millis(700).expect("700ms"),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 0.9,
                            transform: Transform2D {
                                x: 36.0,
                                y: 24.0,
                                scale_x: 0.5,
                                scale_y: 0.5,
                                rotation_deg: 0.0,
                            },
                        }],
                    },
                    Track {
                        id: "track-cap1".to_string(),
                        name: "Captions 1".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-cap1".to_string(),
                            name: "EN Captions".to_string(),
                            media_id: "tr-reel".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    },
                ],
            },
        },
    };
    project.compositions.insert(timed_comp.id.clone(), timed_comp);

    project
        .add_audio_track(
            "comp-reel",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Voiceover".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "VO Take 1".to_string(),
                    media_id: "media-audio".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track");

    let static_comp = Composition {
        id: "comp-deck".to_string(),
        name: "Launch Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Cover Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(24, 36, 54, 255),
                    layers: vec![Layer {
                        id: "layer-badge".to_string(),
                        name: "Badge".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 120.0,
                            scale_x: 2.0,
                            scale_y: 2.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-overlay".to_string(),
                        },
                    }],
                },
                Page {
                    id: "page-2".to_string(),
                    name: "CTA Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(18, 54, 44, 255),
                    layers: Vec::new(),
                },
            ],
        },
    };
    project
        .compositions
        .insert(static_comp.id.clone(), static_comp);

    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width,
            height,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Carousel Deck".to_string(),
            composition_id: "comp-deck".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save campaign project");
    (canonical_dir, project)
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

fn crop_live_viewport_from_snapshot(
    snap: &image::DynamicImage,
    tree: &Value,
    scale: f32,
    canvas_w: u32,
    canvas_h: u32,
) -> RgbaImageBuffer {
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
    let rgba = snap.to_rgba8();
    let mut pixels = Vec::with_capacity((fw * fh * 4) as usize);
    for y in fy..(fy + fh) {
        for x in fx..(fx + fw) {
            pixels.extend_from_slice(&rgba.get_pixel(x, y).0);
        }
    }
    RgbaImageBuffer::new(fw, fh, pixels).expect("cropped viewport")
}

#[test]
fn adversarial_layer_firewall_timeline_modules_and_zonda_ui_isolation() {
    let root = repo_root();

    for rel in [
        "crates/zonda-ui/src/timeline.rs",
        "crates/zonda-ui/src/timeline_cache.rs",
    ] {
        let src = fs::read_to_string(root.join(rel)).expect("read timeline module");
        for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
            assert!(
                !src.contains(forbidden),
                "{rel} must never reference `{forbidden}` (ADR-0001)"
            );
        }
        for name in ["Language", "Locale", "Lang"] {
            let forbidden = format!("enum {name}");
            assert!(
                !src.contains(&forbidden),
                "{rel} must not contain `{forbidden}`"
            );
        }
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend on `{forbidden}`"
        );
    }
}

#[test]
fn fluent_timeline_ui_and_deliverable_keys_localized_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled catalogs");

    let plain_keys = [
        "timeline-track-video",
        "timeline-track-overlay",
        "timeline-track-audio",
        "timeline-track-captions",
        "timeline-action-split",
        "timeline-action-split-tooltip",
        "timeline-action-trim-in",
        "timeline-action-trim-in-tooltip",
        "timeline-action-trim-out",
        "timeline-action-trim-out-tooltip",
        "timeline-action-move-left",
        "timeline-action-move-left-tooltip",
        "timeline-action-move-right",
        "timeline-action-move-right-tooltip",
        "timeline-action-ripple-delete",
        "timeline-action-ripple-delete-tooltip",
        "timeline-tx-split",
        "timeline-tx-trim-in",
        "timeline-tx-trim-out",
        "timeline-tx-move",
        "timeline-tx-ripple-delete",
        "timeline-lane-empty",
        "timeline-scrub-tooltip",
        "deliverable-kind-timed",
        "deliverable-kind-static",
    ];

    let mut en_vals = Vec::new();
    for key in plain_keys {
        let val = catalog.lookup(key);
        assert!(!val.is_empty() && val != key, "missing en key `{key}`");
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_vals.push((key, val));
    }

    let mut clip_args = FluentArgs::new();
    clip_args.set("name", "Hero Shot");
    clip_args.set("start", "00:00:00.000");
    clip_args.set("duration", "00:00:01.000");
    let en_clip_tip = catalog.lookup_args("timeline-clip-tooltip", &clip_args);
    assert!(en_clip_tip.contains("Hero Shot"));

    let mut deliv_args = FluentArgs::new();
    deliv_args.set("name", "Carousel Deck");
    let en_deliv_tip = catalog.lookup_args("deliverable-switch-tooltip", &deliv_args);
    assert!(en_deliv_tip.contains("Carousel Deck"));

    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in en_vals {
        let es_val = catalog.lookup(key);
        assert!(!es_val.is_empty() && es_val != key, "missing es key `{key}`");
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        if key != "timeline-track-audio" {
            assert_ne!(
                en_val, es_val,
                "key `{key}` must localize between en and es (both were `{en_val}`)"
            );
        }
    }

    let es_clip_tip = catalog.lookup_args("timeline-clip-tooltip", &clip_args);
    assert!(es_clip_tip.contains("Hero Shot") && es_clip_tip != en_clip_tip);
    let es_deliv_tip = catalog.lookup_args("deliverable-switch-tooltip", &deliv_args);
    assert!(es_deliv_tip.contains("Carousel Deck") && es_deliv_tip != en_deliv_tip);
}

#[test]
fn timeline_cache_persists_filmstrips_and_waveforms_in_zonda_cache_without_mutating_source() {
    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("CacheStudio");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_dir, project) = create_multitrack_and_static_project(&proj_dir, &scratch_dir);

    let video_asset = canonical_dir.join("assets").join("reel.mp4");
    let audio_asset = canonical_dir.join("assets").join("voiceover.wav");
    let video_hash_before = sha256_file(&video_asset).expect("hash video before");
    let audio_hash_before = sha256_file(&audio_asset).expect("hash audio before");

    let dur = project.media["media-video"]
        .duration
        .expect("video duration");

    // 1. Filmstrip cache miss -> writes PNG strictly under <project>/.zonda/cache/thumbnails/
    let strip1 = load_or_generate_video_filmstrip(
        &canonical_dir,
        &project,
        "media-video",
        Ticks::ZERO,
        dur,
        DEFAULT_FILMSTRIP_TILES,
        DEFAULT_THUMB_TILE_WIDTH,
        DEFAULT_THUMB_TILE_HEIGHT,
    )
    .expect("generate video filmstrip");
    assert!(!strip1.from_cache);
    assert_eq!(
        strip1.width,
        DEFAULT_FILMSTRIP_TILES * DEFAULT_THUMB_TILE_WIDTH
    );
    assert_eq!(strip1.height, DEFAULT_THUMB_TILE_HEIGHT);
    assert!(
        strip1
            .cache_path
            .starts_with(canonical_dir.join(".zonda").join("cache").join("thumbnails"))
    );
    assert!(strip1.cache_path.is_file());
    let png_img = image::open(&strip1.cache_path).expect("open cached filmstrip png");
    assert_eq!(png_img.dimensions(), (strip1.width, strip1.height));

    // Second call hits disk cache directly
    let strip2 = load_or_generate_video_filmstrip(
        &canonical_dir,
        &project,
        "media-video",
        Ticks::ZERO,
        dur,
        DEFAULT_FILMSTRIP_TILES,
        DEFAULT_THUMB_TILE_WIDTH,
        DEFAULT_THUMB_TILE_HEIGHT,
    )
    .expect("load cached filmstrip");
    assert!(strip2.from_cache);
    assert_eq!(strip2.rgba.as_ref(), strip1.rgba.as_ref());

    // Overlay image thumbnail cache
    let ov = load_or_generate_image_thumbnail(
        &canonical_dir,
        &project,
        "media-overlay",
        DEFAULT_THUMB_TILE_WIDTH,
        DEFAULT_THUMB_TILE_HEIGHT,
    )
    .expect("generate overlay thumbnail");
    assert!(!ov.from_cache);
    assert!(
        ov.cache_path
            .starts_with(canonical_dir.join(".zonda").join("cache").join("thumbnails"))
    );

    // 2. Audio waveform peak cache -> writes JSON strictly under <project>/.zonda/cache/waveforms/
    let wf1 = load_or_generate_waveform_peaks(
        &canonical_dir,
        &project,
        "media-audio",
        Ticks::ZERO,
        dur,
        DEFAULT_WAVEFORM_BINS,
    )
    .expect("generate waveform peaks");
    assert!(!wf1.from_cache);
    assert_eq!(wf1.peaks.len(), DEFAULT_WAVEFORM_BINS);
    assert!(
        wf1.peaks
            .iter()
            .copied()
            .fold(0.0_f32, f32::max)
            > 0.5,
        "440Hz WAV must produce strong waveform peaks"
    );
    assert!(
        wf1.cache_path
            .starts_with(canonical_dir.join(".zonda").join("cache").join("waveforms"))
    );

    let wf2 = load_or_generate_waveform_peaks(
        &canonical_dir,
        &project,
        "media-audio",
        Ticks::ZERO,
        dur,
        DEFAULT_WAVEFORM_BINS,
    )
    .expect("load cached waveform peaks");
    assert!(wf2.from_cache);
    assert_eq!(wf2.peaks, wf1.peaks);

    // 3. Corrupt cache recovery: truncating cached JSON regenerates cleanly without panicking
    fs::write(&wf1.cache_path, b"{not valid json").expect("corrupt waveform cache");
    let wf3 = load_or_generate_waveform_peaks(
        &canonical_dir,
        &project,
        "media-audio",
        Ticks::ZERO,
        dur,
        DEFAULT_WAVEFORM_BINS,
    )
    .expect("regenerate corrupted waveform cache");
    assert!(!wf3.from_cache);
    assert_eq!(wf3.peaks, wf1.peaks);

    // 4. warm_timeline_media_cache populates all clips
    let warmed = warm_timeline_media_cache(&canonical_dir, &project, "comp-reel");
    assert!(warmed.filmstrips.contains_key("clip-v1"));
    assert!(warmed.filmstrips.contains_key("clip-ov1"));
    assert!(warmed.waveforms.contains_key("clip-a1"));

    // 5. Path traversal guard rejects escaping subdirs
    assert!(ensure_project_cache_subdir(&canonical_dir, "../escape").is_err());

    // 6. Source media files on disk were NEVER mutated
    assert_eq!(
        sha256_file(&video_asset).expect("hash video after"),
        video_hash_before
    );
    assert_eq!(
        sha256_file(&audio_asset).expect("hash audio after"),
        audio_hash_before
    );
}

#[test]
fn background_cache_worker_reuses_content_keys_across_edits_and_uses_windowed_audio_decode() {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("AsyncCacheStudio");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_dir, mut project) = create_multitrack_and_static_project(&proj_dir, &scratch_dir);

    // 1. Verify windowed audio decode only decodes the requested [1s, 2s) slice of a 3s WAV
    //    (0..1s silence, 1..2s loud 440Hz tone, 2..3s silence).
    let segmented_wav = scratch_dir.join("segmented_3s.wav");
    {
        let sample_rate: u32 = 48_000;
        let num_samples = sample_rate * 3;
        let data_bytes = num_samples * 2;
        let riff_size = 36 + data_bytes;
        let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_size.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..num_samples {
            let pcm: i16 = if (sample_rate..sample_rate * 2).contains(&i) {
                let t = (i as f32) / (sample_rate as f32);
                ((std::f32::consts::PI * 2.0 * 440.0 * t).sin() * 28_000.0) as i16
            } else {
                0
            };
            wav.extend_from_slice(&pcm.to_le_bytes());
        }
        fs::write(&segmented_wav, wav).expect("write 3s segmented wav");
    }

    let tone_window = decode_audio_pcm_range_48k_stereo(
        &segmented_wav,
        Ticks::from_seconds(1).expect("1s"),
        Ticks::from_seconds(1).expect("1s"),
    )
    .expect("decode middle 1s tone window");
    assert!(
        tone_window.frame_count() <= 50_000 && tone_window.frame_count() >= 46_000,
        "windowed decode must return ~1s (48k frames), not full 3s (got {})",
        tone_window.frame_count()
    );
    assert!(
        tone_window.peak_abs() > 0.55,
        "middle 1s window must contain the 440Hz tone (peak={})",
        tone_window.peak_abs()
    );

    let silence_window = decode_audio_pcm_range_48k_stereo(
        &segmented_wav,
        Ticks::from_seconds(2).expect("2s"),
        Ticks::from_seconds(1).expect("1s"),
    )
    .expect("decode trailing 1s silence window");
    assert!(
        silence_window.frame_count() <= 50_000,
        "trailing 1s window must stay bounded to ~1s (got {})",
        silence_window.frame_count()
    );
    assert!(
        silence_window.peak_abs() < 0.01,
        "trailing 1s window must be silent (peak={})",
        silence_window.peak_abs()
    );

    // 2. Verify TimelineCacheWorker runs asynchronously with wakeup callback and content-keyed
    //    deduplication (zero work on unrelated edits, only changed clip on Trim).
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);
    let mut worker = TimelineCacheWorker::start(Box::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    let mut resident_keys: HashSet<TimelineCacheContentKey> = HashSet::new();
    let sync_missing = |worker: &TimelineCacheWorker,
                        resident: &mut HashSet<TimelineCacheContentKey>,
                        proj: &Project|
     -> usize {
        let plan = collect_composition_cache_plan(&canonical_dir, proj, "comp-reel");
        let missing: Vec<_> = plan
            .jobs
            .into_iter()
            .filter(|job| !resident.contains(&job.key))
            .collect();
        let count = missing.len();
        worker.submit_jobs(missing);
        assert!(worker.wait_until_idle(Duration::from_secs(5)));
        for res in worker.drain_results() {
            assert!(!res.failed);
            assert!(res.width > 0 && res.height > 0);
            resident.insert(res.key);
        }
        count
    };

    // Initial open submits 3 jobs (video, overlay, audio) off-thread and invokes opaque wakeup.
    assert_eq!(sync_missing(&worker, &mut resident_keys, &project), 3);
    assert_eq!(worker.stats().completed_jobs, 3);
    assert!(wake_count.load(Ordering::SeqCst) >= 3);

    // Unrelated edit (renaming a deliverable) -> 0 new cache jobs, 0 disk reads!
    project
        .deliverables
        .get_mut("deliv-timed")
        .expect("deliv-timed")
        .name = "Reel Master v2".to_string();
    assert_eq!(sync_missing(&worker, &mut resident_keys, &project), 0);
    assert_eq!(worker.stats().completed_jobs, 3);

    // Trimming the overlay clip (still image) -> 0 new cache jobs (range-independent)!
    if let CompositionKind::Timed { timeline } = &mut project
        .compositions
        .get_mut("comp-reel")
        .expect("comp-reel")
        .body
    {
        timeline.tracks[1].clips[0].duration = Ticks::from_millis(500).expect("500ms");
    }
    assert_eq!(sync_missing(&worker, &mut resident_keys, &project), 0);
    assert_eq!(worker.stats().completed_jobs, 3);

    // Trimming only the video clip's duration -> submits ONLY 1 job (untouched overlay + audio reused)!
    if let CompositionKind::Timed { timeline } = &mut project
        .compositions
        .get_mut("comp-reel")
        .expect("comp-reel")
        .body
    {
        timeline.tracks[0].clips[0].duration = Ticks::from_millis(600).expect("600ms");
    }
    assert_eq!(sync_missing(&worker, &mut resident_keys, &project), 1);
    assert_eq!(worker.stats().completed_jobs, 4);

    worker.stop();
}

#[test]
fn coalesced_120hz_scrub_uses_pending_seek_mailbox_and_updates_target_playhead() {
    let tmp = TempDir::new().expect("tempdir");
    let scratch_dir = tmp.path().join("enc");
    let (canonical_scratch, _) =
        init_project_in_dir(&scratch_dir, "Enc", "2026-12-15T00:00:00Z").expect("init enc");
    let clip_60fps = encode_60fps_h264_clip(&canonical_scratch, "scrub_60fps.mp4", 60);

    let proj_dir = tmp.path().join("ScrubProj");
    let (canonical_proj, mut project) =
        init_project_in_dir(&proj_dir, "Scrub Studio", "2026-12-15T00:00:00Z")
            .expect("init scrub project");
    let media = smart_media_import(
        &canonical_proj,
        &clip_60fps,
        "media-60",
        ImportOptions {
            asset_file_name: Some("scrub_60fps.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import 60fps clip");
    let dur = media.duration.expect("duration");
    project.media.insert(media.id.clone(), media);
    project.compositions.insert(
        "comp-scrub".to_string(),
        Composition {
            id: "comp-scrub".to_string(),
            name: "Scrub Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(16, 18, 22, 255),
                    frame_rate: FrameRate::FPS_60,
                    duration: dur,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Clip 1".to_string(),
                            media_id: "media-60".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: dur,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                        }],
                    }],
                },
            },
        },
    );
    save_project_dir(&canonical_proj, &project).expect("save scrub project");

    let mut controller = VideoPlaybackController::open_for_project(
        &canonical_proj,
        &project,
        0,
        None,
        Some("comp-scrub"),
        Ticks::ZERO,
        false,
        WakeupSlot::new(),
        true,
    )
    .expect("open playback controller");

    // Rapid 120Hz scrub burst (non-blocking intermediate moves) -> coalesces in pending_seek mailbox
    for step in 1..=40 {
        let frac = (step as f32) / 50.0;
        let _ = controller.scrub_normalized(&project, frac, false);
        assert!(controller.is_scrubbing());
    }
    let final_ticks = controller.scrub_normalized(&project, 0.80, true);
    assert!(!controller.is_scrubbing());
    assert_eq!(controller.playhead(), final_ticks);
    assert!(
        controller.coalesced_seek_count() > 0,
        "rapid 120Hz scrubbing must coalesce stale seeks in zonda-media's pending_seek mailbox"
    );
}

#[tokio::test]
async fn timeline_edit_transactions_trim_split_move_ripple_delete_sync_over_ws_and_undo() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("EditTimeline");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = create_multitrack_and_static_project(&project_dir, &scratch_dir);

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let _ = conn
        .open_project(&canonical_proj, Some(&config_dir))
        .await
        .expect("open project");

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
        .expect("hello");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    let expect_ws_applied = |outcome: Option<MirrorSyncOutcome>, expected_rev: u64| {
        assert_eq!(
            outcome,
            Some(MirrorSyncOutcome::Applied {
                revision: expected_rev
            }),
            "expected incremental WS diff apply to revision {expected_rev}"
        );
    };

    // 1. Split clip-v1 at exact 500ms -> 2 clips on track-v1
    let split_at = Ticks::from_millis(500).expect("500ms");
    let (new_clip_id, split_tx) = build_split_clip_transaction(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1",
        split_at,
        "Split clip".to_string(),
    )
    .expect("build split tx");
    assert_eq!(new_clip_id, "clip-v1-part-2");

    let resp1 = conn
        .dispatch_tx(&canonical_proj, &split_tx)
        .await
        .expect("dispatch split");
    assert_eq!(resp1.revision, 1);
    let ev1 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev1)
            .await
            .expect("reconcile split"),
        1,
    );
    let snap1 = build_timeline_snapshot(mirror.project(), "comp-reel").expect("snap1");
    assert_eq!(snap1.lanes[0].clips.len(), 2);
    assert_eq!(snap1.lanes[0].clips[0].duration, split_at);
    assert_eq!(snap1.lanes[0].clips[1].timeline_in, split_at);

    // 2. Trim-Out on clip-v1-part-2 to 300ms exact duration
    let trim_dur = Ticks::from_millis(300).expect("300ms");
    let trim_out_tx = build_trim_clip_out_transaction(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1-part-2",
        trim_dur,
        "Trim out".to_string(),
    )
    .expect("build trim out tx");
    let resp2 = conn
        .dispatch_tx(&canonical_proj, &trim_out_tx)
        .await
        .expect("dispatch trim out");
    assert_eq!(resp2.revision, 2);
    let ev2 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev2)
            .await
            .expect("reconcile trim out"),
        2,
    );
    let snap2 = build_timeline_snapshot(mirror.project(), "comp-reel").expect("snap2");
    assert_eq!(snap2.lanes[0].clips[1].duration, trim_dur);

    // 3. Move clip-v1-part-2 right by exact frame-aligned nudge ticks
    let move_target = resolve_nudge_move_target(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1-part-2",
        1,
    )
    .expect("nudge right target");
    assert!(move_target > split_at);
    let move_tx = build_move_clip_transaction(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1-part-2",
        None,
        move_target,
        "Move clip".to_string(),
    )
    .expect("build move tx");
    let resp3 = conn
        .dispatch_tx(&canonical_proj, &move_tx)
        .await
        .expect("dispatch move");
    assert_eq!(resp3.revision, 3);
    let ev3 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev3)
            .await
            .expect("reconcile move"),
        3,
    );
    let snap3 = build_timeline_snapshot(mirror.project(), "comp-reel").expect("snap3");
    assert_eq!(snap3.lanes[0].clips[1].timeline_in, move_target);

    // 4. Trim-In on clip-v1 to 100ms exact ticks
    let trim_in_target = Ticks::from_millis(100).expect("100ms");
    let trim_in_tx = build_trim_clip_in_transaction(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1",
        trim_in_target,
        "Trim in".to_string(),
    )
    .expect("build trim in tx");
    let resp4 = conn
        .dispatch_tx(&canonical_proj, &trim_in_tx)
        .await
        .expect("dispatch trim in");
    assert_eq!(resp4.revision, 4);
    let ev4 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev4)
            .await
            .expect("reconcile trim in"),
        4,
    );

    // 5. Ripple-Delete clip-v1 -> removes clip-v1 and shifts clip-v1-part-2 left by exact removed duration
    let removed_dur = build_timeline_snapshot(mirror.project(), "comp-reel")
        .expect("snap4")
        .lanes[0]
        .clips[0]
        .duration;
    let ripple_tx = build_ripple_delete_clip_transaction(
        mirror.project(),
        "comp-reel",
        "track-v1",
        "clip-v1",
        "Ripple delete".to_string(),
    )
    .expect("build ripple delete tx");
    let resp5 = conn
        .dispatch_tx(&canonical_proj, &ripple_tx)
        .await
        .expect("dispatch ripple delete");
    assert_eq!(resp5.revision, 5);
    let ev5 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev5)
            .await
            .expect("reconcile ripple delete"),
        5,
    );
    let snap5 = build_timeline_snapshot(mirror.project(), "comp-reel").expect("snap5");
    assert_eq!(snap5.lanes[0].clips.len(), 1);
    assert_eq!(snap5.lanes[0].clips[0].clip_id, "clip-v1-part-2");
    assert_eq!(
        snap5.lanes[0].clips[0].timeline_in,
        move_target.checked_sub(removed_dur).expect("shifted in")
    );

    // 6. Undo Ripple-Delete via zondad -> restores both clips cleanly via WS diff
    let undo_res = conn.undo(&canonical_proj).await.expect("undo ripple delete");
    assert_eq!(undo_res.revision, 6);
    let ev6 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws timeout")
        .expect("ws frame")
        .expect("ws parse");
    expect_ws_applied(
        mirror
            .reconcile_ws_event_detailed(&conn, &ev6)
            .await
            .expect("reconcile undo"),
        6,
    );
    let snap6 = build_timeline_snapshot(mirror.project(), "comp-reel").expect("snap6");
    assert_eq!(snap6.lanes[0].clips.len(), 2);

    let _ = ws.close().await;
    let _ = conn.shutdown().await;
}

#[test]
fn headless_rune_multitrack_timeline_scrub_edit_and_timed_static_swap_en_es_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("CampaignStudio");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, _) = create_multitrack_and_static_project(&project_dir, &scratch_dir);

    let read_tree = |p: &Path| -> Value {
        let v: Value = serde_json::from_str(
            &fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())),
        )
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

    // --- Run 1: Multi-track Timeline EN snapshot & tree ---
    let en_snap = tmp.path().join("u4d_timeline_en.png");
    let en_tree_path = tmp.path().join("u4d_timeline_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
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
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui timeline en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui timeline en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_tree(&en_tree_path);
    assert_eq!(en_tree["animating"], Value::Bool(false));
    for key in [
        "canvas-gpu-viewport",
        "slot-video-transport",
        "video-playhead-track",
        "video-playhead-needle",
        "timeline-edit-actions",
        "btn-timeline-split",
        "btn-timeline-trim-in",
        "btn-timeline-trim-out",
        "btn-timeline-move-left",
        "btn-timeline-move-right",
        "btn-timeline-ripple-delete",
        "timeline-lane-video",
        "timeline-lane-overlay",
        "timeline-lane-audio",
        "timeline-lane-captions",
        "timeline-clip-clip-v1",
        "timeline-clip-clip-ov1",
        "timeline-clip-clip-a1",
        "timeline-clip-clip-cap1",
        "deliverable-item-deliv-timed",
        "deliverable-item-deliv-static",
    ] {
        assert!(
            find_element(&en_tree, key).is_some(),
            "expected key `{key}` in U4d multi-track Timeline tree"
        );
    }
    // Slide Strip must NOT be shown while timed Composition is active
    assert!(find_element(&en_tree, "slot-slide-strip").is_none());

    // Verify filmstrip PNG & waveform JSON caches exist under <project>/.zonda/cache/
    let thumbs_dir = canonical_proj.join(".zonda").join("cache").join("thumbnails");
    let waveforms_dir = canonical_proj.join(".zonda").join("cache").join("waveforms");
    assert!(
        fs::read_dir(&thumbs_dir)
            .expect("read thumbs dir")
            .count()
            >= 2,
        "expected cached video filmstrip & overlay thumbnail under .zonda/cache/thumbnails/"
    );
    assert!(
        fs::read_dir(&waveforms_dir)
            .expect("read waveforms dir")
            .count()
            >= 1,
        "expected cached audio waveform peaks under .zonda/cache/waveforms/"
    );

    let en_img = image::open(&en_snap).expect("open en snap");
    let initial_crop = crop_live_viewport_from_snapshot(&en_img, &en_tree, 2.0, 128, 96);

    // --- Run 2: Multi-track Timeline ES snapshot & tree ---
    let es_snap = tmp.path().join("u4d_timeline_es.png");
    let es_tree_path = tmp.path().join("u4d_timeline_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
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
            "--deliverable",
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui timeline es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui timeline es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );
    let es_tree = read_tree(&es_tree_path);
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    for expected in [
        "Vídeo",
        "Superposición",
        "Audio",
        "Subtítulos",
        "Dividir",
        "Recortar ini.",
        "Recortar fin",
        "Borrar rizo",
        "Temporal",
        "Estática",
    ] {
        assert!(
            es_texts.iter().any(|s| s.contains(expected)),
            "es Timeline tree must localize `{expected}`, got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Run 3: Scripted 120Hz Scrub (0 view rebuilds!) -> visible target video frame ---
    let scrub_script = tmp.path().join("scrub_only.json");
    fs::write(
        &scrub_script,
        r#"[
            {"t": 0.03, "type": "drag", "key": "video-playhead-track", "dx": 140, "dur": 0.18}
        ]"#,
    )
    .expect("write scrub script");
    let scrub_snap = tmp.path().join("u4d_scrubbed_en.png");
    let scrub_tree_base = tmp.path().join("u4d_scrubbed.json");
    let scrub_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            scrub_script.to_str().expect("scrub script"),
            "--snap",
            scrub_snap.to_str().expect("scrub snap"),
            "--tree",
            scrub_tree_base.to_str().expect("scrub tree"),
            "--tree-at",
            "0.01,0.08,0.14,0.19",
            "--fps",
            "120",
            "--at",
            "0.23",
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
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui scrub script");
    let scrub_stderr = String::from_utf8_lossy(&scrub_out.stderr);
    assert!(
        scrub_out.status.success(),
        "zonda-ui scrub script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&scrub_out.stdout),
        scrub_stderr
    );

    let s0_before = read_tree(&tmp.path().join("u4d_scrubbed.0.json"));
    let s1_mid1 = read_tree(&tmp.path().join("u4d_scrubbed.1.json"));
    let s2_mid2 = read_tree(&tmp.path().join("u4d_scrubbed.2.json"));
    let s3_mid3 = read_tree(&tmp.path().join("u4d_scrubbed.3.json"));
    let s4_after = read_tree(&scrub_tree_base);

    // ZERO view() rebuilds across pointer-move ticks of the 120Hz scrub drag!
    let r_before = tree_view_rebuilds(&s0_before);
    let r_mid1 = tree_view_rebuilds(&s1_mid1);
    let r_mid2 = tree_view_rebuilds(&s2_mid2);
    let r_mid3 = tree_view_rebuilds(&s3_mid3);
    let r_after = tree_view_rebuilds(&s4_after);
    assert_eq!(
        r_mid1, r_before,
        "scrub pointer-move must NOT rebuild view() (counts: before={r_before}, mid1={r_mid1}, mid2={r_mid2}, mid3={r_mid3}, after={r_after})"
    );
    assert_eq!(
        r_mid2, r_mid1,
        "scrub pointer-move must NOT rebuild view() (counts: before={r_before}, mid1={r_mid1}, mid2={r_mid2}, mid3={r_mid3}, after={r_after})"
    );
    assert_eq!(
        r_mid3, r_mid1,
        "scrub pointer-move must NOT rebuild view() (counts: before={r_before}, mid1={r_mid1}, mid2={r_mid2}, mid3={r_mid3}, after={r_after})"
    );
    assert_eq!(
        r_after, r_mid1,
        "scrub release must stay live-only with 0 view() rebuilds (counts: before={r_before}, mid1={r_mid1}, mid2={r_mid2}, mid3={r_mid3}, after={r_after})"
    );

    // LiveText timecode & Live<T> playhead needle moved smoothly across the drag
    let tc0 = element_text(&s0_before, "video-hud-timecode");
    let tc_end = element_text(&s4_after, "video-hud-timecode");
    assert!(
        tc_end > tc0,
        "scrubbing must advance LiveText timecode ({tc0} -> {tc_end})"
    );
    let nx0 = element_rect(&s0_before, "video-playhead-needle")[0];
    let nx1 = element_rect(&s1_mid1, "video-playhead-needle")[0];
    let nx_end = element_rect(&s4_after, "video-playhead-needle")[0];
    assert!(
        nx1 > nx0 && nx_end > nx1,
        "Live<[f32; 2]> playhead needle must track scrub drag ({nx0} -> {nx1} -> {nx_end})"
    );
    assert_eq!(s4_after["animating"], Value::Bool(false));

    // Verify GPU video viewport visibly updated to the target video frame after scrubbing
    let scrub_img = image::open(&scrub_snap).expect("open scrub snap");
    let scrubbed_crop = crop_live_viewport_from_snapshot(&scrub_img, &s4_after, 2.0, 128, 96);
    let frame_diff = compare_rgba_images(&initial_crop, &scrubbed_crop).expect("compare frames");
    assert!(
        frame_diff.max_channel_delta > 40,
        "scrubbing playhead must seek zonda-media and display target video frame (delta={})",
        frame_diff.max_channel_delta
    );

    if should_enforce_120hz_frame_budget() {
        let (over, total) = parse_over_budget_frames(&scrub_stderr)
            .expect("expected Rune frame-budget summary in scrub stderr");
        assert!(total > 0);
        assert_eq!(
            over, 0,
            "120fps scrub run had frames > 8.33 ms:\n{scrub_stderr}"
        );
    }

    // --- Run 4: Scripted Scrub -> Split -> Trim Out -> Switch to Static Slide Strip -> Switch back to Timed ---
    let edit_swap_script = tmp.path().join("edit_and_swap.json");
    fs::write(
        &edit_swap_script,
        r#"[
            {"t": 0.05, "type": "drag", "key": "video-playhead-track", "dx": 40, "dur": 0.12},
            {"t": 0.24, "type": "tap", "key": "btn-timeline-split", "hold": 0.02},
            {"t": 0.36, "type": "tap", "key": "btn-timeline-trim-out", "hold": 0.02},
            {"t": 0.48, "type": "tap", "key": "deliverable-item-deliv-static", "hold": 0.02},
            {"t": 0.64, "type": "tap", "key": "deliverable-item-deliv-timed", "hold": 0.02}
        ]"#,
    )
    .expect("write edit_and_swap script");

    let swap_tree_base = tmp.path().join("u4d_edit_swap.json");
    let edit_swap_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            edit_swap_script.to_str().expect("edit swap script"),
            "--tree",
            swap_tree_base.to_str().expect("swap tree base"),
            "--tree-at",
            "0.32,0.44,0.58",
            "--fps",
            "120",
            "--at",
            "0.76",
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
            "deliv-timed",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui edit and swap script");
    let edit_swap_stderr = String::from_utf8_lossy(&edit_swap_out.stderr);
    assert!(
        edit_swap_out.status.success(),
        "zonda-ui edit_and_swap failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&edit_swap_out.stdout),
        edit_swap_stderr
    );

    let after_split = read_tree(&tmp.path().join("u4d_edit_swap.0.json"));
    let after_trim = read_tree(&tmp.path().join("u4d_edit_swap.1.json"));
    let on_static = read_tree(&tmp.path().join("u4d_edit_swap.2.json"));
    let back_on_timed = read_tree(&swap_tree_base);

    // Split created clip-v1-part-2 immediately via WS diff
    assert!(
        find_element(&after_split, "timeline-clip-clip-v1").is_some()
            && find_element(&after_split, "timeline-clip-clip-v1-part-2").is_some(),
        "Split at playhead must produce clip-v1-part-2 immediately in Timeline tree"
    );
    let split_part2_w = element_rect(&after_split, "timeline-clip-clip-v1-part-2")[2];
    let trimmed_part2_w = element_rect(&after_trim, "timeline-clip-clip-v1-part-2")[2];
    assert!(
        trimmed_part2_w < split_part2_w,
        "Trim Out must visibly shorten clip-v1-part-2 ({split_part2_w} -> {trimmed_part2_w})"
    );

    // Switching to static Deliverable swapped Timeline for U4a Slide Strip automatically!
    assert!(
        find_element(&on_static, "slot-slide-strip").is_some()
            && find_element(&on_static, "slide-card-page-1").is_some()
            && find_element(&on_static, "slide-card-page-2").is_some(),
        "switching to static Deliverable must automatically display U4a Slide Strip"
    );
    assert!(
        find_element(&on_static, "slot-video-transport").is_none(),
        "multi-track Timeline must swap out when active Deliverable is static"
    );

    // Switching back to timed Deliverable restored the multi-track Timeline with edited clips!
    assert!(
        find_element(&back_on_timed, "slot-video-transport").is_some()
            && find_element(&back_on_timed, "timeline-clip-clip-v1-part-2").is_some()
            && find_element(&back_on_timed, "slot-slide-strip").is_none(),
        "switching back to timed Deliverable must restore multi-track Timeline"
    );

    // Confirm zonda.json on disk persisted the Split + Trim transactions atomically
    let (_, persisted) = load_project_dir(&canonical_proj).expect("reload persisted zonda.json");
    let persisted_snap = build_timeline_snapshot(&persisted, "comp-reel").expect("persisted snap");
    assert_eq!(persisted_snap.lanes[0].clips.len(), 2);
    assert_eq!(persisted_snap.lanes[0].clips[1].clip_id, "clip-v1-part-2");

    // --- Run 5: Capture switched-to-static snapshot golden for visual verification ---
    let static_swap_snap = tmp.path().join("u4d_timeline_switched_static_en.png");
    let static_swap_tree_path = tmp.path().join("u4d_timeline_switched_static_en.json");
    let static_swap_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            static_swap_snap.to_str().expect("static swap snap"),
            "--tree",
            static_swap_tree_path.to_str().expect("static swap tree"),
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
            "--deliverable",
            "deliv-static",
            "--layout",
            "editor-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui static deliverable");
    assert!(static_swap_out.status.success());
    let static_swap_tree = read_tree(&static_swap_tree_path);
    assert!(find_element(&static_swap_tree, "slot-slide-strip").is_some());
    let static_swap_img = image::open(&static_swap_snap).expect("open static swap snap");

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all three U4d snapshot goldens ---
    let golden_checks = [
        ("u4d_timeline_en_golden.png", &en_snap, &en_img),
        ("u4d_timeline_es_golden.png", &es_snap, &es_img),
        (
            "u4d_timeline_switched_static_en_golden.png",
            &static_swap_snap,
            &static_swap_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U4d snapshot golden");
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
        for (label, stderr) in [
            ("EN timeline", &en_stderr),
            ("ES timeline", &es_stderr),
            ("Edit & swap script", &edit_swap_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
