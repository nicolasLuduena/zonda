use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    Layer, LayerKind, Page, Timeline, Track, TrackKind, Transform2D, load_project_dir,
    save_project_dir, sha256_file,
};
use zonda_media::{ExportJobState, decode_frame_at, probe_video};
use zonda_render::{RgbaImageBuffer, compare_rgba_images, decode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .output()
        .expect("execute zonda binary")
}

fn assert_non_blank(img: &RgbaImageBuffer, label: &str) {
    assert!(!img.pixels.is_empty(), "{label} pixel buffer is empty");
    let first = &img.pixels[0..4];
    let has_variation = img
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px.as_slice() != first);
    assert!(
        has_variation,
        "{label} appears blank/uniform (all pixels == {first:?})"
    );
}

#[test]
fn cli_export_mp4_renders_video_plus_image_overlay_matches_render_frame_goldens_and_preserves_source()
{
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("v3-mp4-export");
    let proj_str = project_dir.to_string_lossy().to_string();

    // Copy fixtures into an isolated source folder so we can assert source immutability.
    let src_dir = tmp.path().join("sources");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    let src_video = src_dir.join("bt709_quads.mp4");
    let src_overlay = src_dir.join("overlay_quad.png");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy mp4 fixture");
    fs::copy(fixture_quad_png(), &src_overlay).expect("copy png fixture");

    let video_sha_before = sha256_file(&src_video).expect("video sha before");
    let video_mtime_before = fs::metadata(&src_video)
        .expect("video meta before")
        .modified()
        .expect("video mtime before");
    let img_sha_before = sha256_file(&src_overlay).expect("img sha before");
    let img_mtime_before = fs::metadata(&src_overlay)
        .expect("img meta before")
        .modified()
        .expect("img mtime before");

    // 1. Create project and import both video and static overlay image via CLI.
    let new_out = run_zonda(
        &["project", "new", "V3 MP4 Export", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    let import_vid = run_zonda(
        &[
            "import",
            src_video.to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-video",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_vid.status.success(),
        "import video failed: {}",
        String::from_utf8_lossy(&import_vid.stderr)
    );

    let import_img = run_zonda(
        &[
            "import",
            src_overlay.to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-overlay",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_img.status.success(),
        "import overlay image failed: {}",
        String::from_utf8_lossy(&import_img.stderr)
    );

    // 2. Build a timed Composition with video clip + overlaid static image layer + MP4 Deliverable.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Video With Overlay".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![
                        Track {
                            id: "track-video".to_string(),
                            name: "Main Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-video".to_string(),
                                name: "BT.709 Quads".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: one_sec,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                        Track {
                            id: "track-overlay".to_string(),
                            name: "Static Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-overlay".to_string(),
                                name: "Corner Quad".to_string(),
                                media_id: "media-overlay".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: one_sec,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 48.0,
                                    scale_x: 1.0,
                                    scale_y: 1.0,
                                    rotation_deg: 0.0,
                                },
                            }],
                        },
                    ],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-cut".to_string(),
        Deliverable {
            id: "deliv-cut".to_string(),
            name: "Master Cut MP4".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 256,
            height: 192,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");

    // 3. Export MP4 via `zonda export --mp4 --json`.
    let export_out = run_zonda(
        &[
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-cut",
            "--out",
            "master-cut.mp4",
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        export_out.status.success(),
        "zonda export --mp4 failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&export_out.stdout),
        String::from_utf8_lossy(&export_out.stderr)
    );

    // Verify structured JSON progress output reports Completed 30/30 frames.
    let stdout_json: serde_json::Value =
        serde_json::from_slice(&export_out.stdout).expect("parse export --json output");
    assert_eq!(stdout_json["width"], 256);
    assert_eq!(stdout_json["height"], 192);
    assert_eq!(stdout_json["frames_encoded"], 30);
    assert_eq!(stdout_json["progress"]["current_frame"], 30);
    assert_eq!(stdout_json["progress"]["total_frames"], 30);
    assert_eq!(
        serde_json::from_value::<ExportJobState>(stdout_json["progress"]["state"].clone())
            .expect("progress state"),
        ExportJobState::Completed
    );

    let mp4_path = canonical_dir.join(EXPORTS_DIR_NAME).join("master-cut.mp4");
    assert!(mp4_path.is_file(), "expected MP4 at {}", mp4_path.display());

    // 4. Probe exported MP4 for exact dimensions, H.264 stream, frame count, and duration within 1 tick.
    let probe = probe_video(&mp4_path).expect("probe exported mp4");
    assert_eq!(probe.width, 256);
    assert_eq!(probe.height, 192);
    assert_eq!(probe.codec_name, "h264");
    assert!(probe.is_yuv420p);
    assert_eq!(probe.frame_count, 30);
    assert_eq!(probe.frame_rate, FrameRate::FPS_30);

    let frame_tick = FrameRate::FPS_30
        .ticks_per_frame()
        .expect("ticks/frame")
        .as_i64();
    let dur_delta = (probe.duration.as_i64() - one_sec.as_i64()).abs();
    assert!(
        dur_delta <= frame_tick,
        "MP4 duration {} differs from 1s ({}) by more than 1 frame tick ({})",
        probe.duration.as_i64(),
        one_sec.as_i64(),
        frame_tick
    );

    // 5. Compare decoded MP4 frames at sampled timestamps (frames 0, 15, 25) against
    //    `zonda render-frame` headless PNG goldens rendered by the exact same `zonda-render` pipeline.
    let sampled_ticks = [0_i64, 352_800_000_i64, 588_000_000_i64];
    let mut decoded_frames = Vec::new();
    for ticks in sampled_ticks {
        let ticks_str = ticks.to_string();
        let ref_png_name = format!("golden-ref-{ticks}.png");
        let ref_out = run_zonda(
            &[
                "render-frame",
                "--t",
                &ticks_str,
                "--project",
                &proj_str,
                "--deliverable",
                "deliv-cut",
                "--out",
                &ref_png_name,
            ],
            &config_dir,
            &projects_dir,
        );
        assert!(
            ref_out.status.success(),
            "render-frame --t {ticks} failed: {}",
            String::from_utf8_lossy(&ref_out.stderr)
        );
        let ref_png = decode_png_bytes(
            &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join(&ref_png_name)).expect("read ref"),
        )
        .expect("decode ref png");

        let decoded = decode_frame_at(&mp4_path, Ticks::new(ticks)).expect("decode mp4 frame");
        assert_eq!(decoded.width, 256);
        assert_eq!(decoded.height, 192);
        let decoded_rgba = RgbaImageBuffer::new(
            decoded.width,
            decoded.height,
            decoded.to_rgba8().expect("to_rgba8"),
        )
        .expect("valid rgba buffer");
        assert_non_blank(&decoded_rgba, &format!("decoded mp4 frame t={ticks}"));

        let metrics = compare_rgba_images(&ref_png, &decoded_rgba).expect("compare frame parity");
        assert!(
            metrics.psnr_db >= 32.0,
            "decoded MP4 frame at t={ticks} PSNR {:.2} dB < 32.0 dB (max_delta={})",
            metrics.psnr_db,
            metrics.max_channel_delta
        );

        decoded_frames.push(decoded_rgba.pixels);
    }

    // Confirm sampled timestamps decode distinct video frames over time.
    assert_ne!(decoded_frames[0], decoded_frames[1]);
    assert_ne!(decoded_frames[1], decoded_frames[2]);
    assert_ne!(decoded_frames[0], decoded_frames[2]);

    // 6. Verify source video & overlay image SHA-256 and mtime are untouched.
    assert_eq!(sha256_file(&src_video).expect("video sha after"), video_sha_before);
    assert_eq!(
        fs::metadata(&src_video)
            .expect("video meta after")
            .modified()
            .expect("video mtime after"),
        video_mtime_before
    );
    assert_eq!(sha256_file(&src_overlay).expect("img sha after"), img_sha_before);
    assert_eq!(
        fs::metadata(&src_overlay)
            .expect("img meta after")
            .modified()
            .expect("img mtime after"),
        img_mtime_before
    );
}

#[test]
fn cli_export_mp4_rejects_path_escapes_symlinks_conflicting_flags_and_static_compositions() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("adv-mp4-cli");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Adv MP4", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let import_vid = run_zonda(
        &[
            "import",
            fixture_bt709_mp4().to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-video",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(import_vid.status.success());

    let import_img = run_zonda(
        &[
            "import",
            fixture_quad_png().to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-img",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(import_img.status.success());

    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Clip 1".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "P1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "Img".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 32.0,
                            y: 32.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-img".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Timed MP4".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Static Poster".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 64,
            height: 64,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save");

    let exports_dir = canonical_dir.join(EXPORTS_DIR_NAME);
    let assert_clean_failure = |out: &Output, label: &str| {
        assert!(
            !out.status.success(),
            "{label} should have failed, stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked at"), "{label} panicked:\n{stderr}");
        assert!(!stderr.trim().is_empty(), "{label} printed empty stderr");
    };

    // 1. Path traversal & absolute `--out` rejected before creating `exports/`.
    let abs_escape = tmp.path().join("abs-escape.mp4");
    let abs_str = abs_escape.to_string_lossy().to_string();
    for bad_out in ["../escape.mp4", "nested/../../escape.mp4", abs_str.as_str()] {
        let out = run_zonda(
            &[
                "export",
                "--mp4",
                "--project",
                &proj_str,
                "--deliverable",
                "deliv-timed",
                "--out",
                bad_out,
            ],
            &config_dir,
            &projects_dir,
        );
        assert_clean_failure(&out, &format!("bad --out {bad_out}"));
        assert!(!exports_dir.exists(), "bad --out `{bad_out}` must not create exports/");
    }
    assert!(!abs_escape.exists());
    assert!(!canonical_dir.join("escape.mp4").exists());

    // 2. Conflicting `--mp4 --png` fails cleanly.
    let conflict = run_zonda(
        &[
            "export",
            "--mp4",
            "--png",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-timed",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&conflict, "conflicting --mp4 --png");

    // 3. Static composition with `--mp4` fails cleanly without panic.
    let static_mp4 = run_zonda(
        &[
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-static",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&static_mp4, "static composition --mp4");
    assert!(!exports_dir.exists());

    // 4. Symlinked `<project>/exports` escaping project root is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside-mp4");
        fs::create_dir_all(&outside).expect("mkdir outside");
        symlink(&outside, &exports_dir).expect("symlink exports");

        let sym_out = run_zonda(
            &[
                "export",
                "--mp4",
                "--project",
                &proj_str,
                "--deliverable",
                "deliv-timed",
            ],
            &config_dir,
            &projects_dir,
        );
        assert_clean_failure(&sym_out, "symlinked exports/ --mp4");
        assert!(
            fs::read_dir(&outside).expect("read outside").next().is_none(),
            "symlink escape must not create files outside project"
        );
    }
}
