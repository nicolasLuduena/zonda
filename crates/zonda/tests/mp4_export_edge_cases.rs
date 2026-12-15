use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    Timeline, Track, TrackKind, Transform2D, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_media::{decode_frame_at, probe_video};
use zonda_render::{RgbaImageBuffer, compare_rgba_images, decode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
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

#[test]
fn cli_export_mp4_supports_direct_composition_gaps_time_bounded_overlay_and_out_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, _) =
        init_project_in_dir(&tmp.path().join("direct-mp4"), "Direct MP4", "2026-12-15T10:00:00Z")
            .expect("init");
    let proj_str = canonical_dir.to_string_lossy().to_string();

    let import_vid = Command::new(zonda_bin())
        .args([
            "import",
            fixture_bt709_mp4().to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-vid",
        ])
        .env_remove("HOME")
        .output()
        .expect("import video");
    assert!(import_vid.status.success());

    let import_img = Command::new(zonda_bin())
        .args([
            "import",
            fixture_quad_png().to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-ov",
        ])
        .env_remove("HOME")
        .output()
        .expect("import overlay");
    assert!(import_img.status.success());

    let (_, mut doc) = load_project_dir(&canonical_dir).expect("load");
    let half_sec = Ticks::from_millis(500).expect("500ms");
    let quarter_sec = Ticks::from_millis(250).expect("250ms");
    let one_sec = Ticks::from_seconds(1).expect("1s");

    // Timed composition with:
    // - Video clip on [0.0s, 0.75s) leaving [0.75s, 1.0s) as a blue-gray background gap
    // - Static overlay image active only on [0.25s, 0.75s)
    doc.compositions.insert(
        "comp-direct".to_string(),
        Composition {
            id: "comp-direct".to_string(),
            name: "Direct Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 45, 90, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![
                        Track {
                            id: "v1".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "c-vid".to_string(),
                                name: "Clip".to_string(),
                                media_id: "media-vid".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: Ticks::from_millis(750).expect("750ms"),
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
                            id: "ov1".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: vec![Clip {
                                id: "c-ov".to_string(),
                                name: "Badge".to_string(),
                                media_id: "media-ov".to_string(),
                                timeline_in: quarter_sec,
                                duration: half_sec,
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
    // Odd-dimension deliverable to test clean rejection.
    doc.deliverables.insert(
        "deliv-odd".to_string(),
        Deliverable {
            id: "deliv-odd".to_string(),
            name: "Odd Dimensions".to_string(),
            composition_id: "comp-direct".to_string(),
            format: ExportFormat::Mp4,
            width: 127,
            height: 95,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &doc).expect("save");

    // 1. Odd deliverable dimensions must fail cleanly before creating exports/.
    let odd_out = Command::new(zonda_bin())
        .args([
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-odd",
        ])
        .env_remove("HOME")
        .output()
        .expect("odd export");
    assert!(!odd_out.status.success());
    assert!(!canonical_dir.join(EXPORTS_DIR_NAME).exists());

    // 2. Passing both --deliverable and --composition fails cleanly.
    let conflict_out = Command::new(zonda_bin())
        .args([
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-odd",
            "--composition",
            "comp-direct",
        ])
        .env_remove("HOME")
        .output()
        .expect("conflict export");
    assert!(!conflict_out.status.success());

    // 3. Direct `--composition comp-direct` export to `--out-dir` succeeds and matches render-frame!
    let custom_out = tmp.path().join("custom-mp4-out");
    let exp_out = Command::new(zonda_bin())
        .args([
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--composition",
            "comp-direct",
            "--out-dir",
            custom_out.to_string_lossy().as_ref(),
            "--out",
            "direct",
        ])
        .env_remove("HOME")
        .output()
        .expect("direct export");
    assert!(
        exp_out.status.success(),
        "direct --composition --mp4 failed:\nstderr:\n{}",
        String::from_utf8_lossy(&exp_out.stderr)
    );

    let mp4_path = custom_out.join("direct.mp4");
    assert!(mp4_path.is_file());
    let probe = probe_video(&mp4_path).expect("probe");
    assert_eq!((probe.width, probe.height), (128, 96));
    assert_eq!(probe.codec_name, "h264");
    assert_eq!(probe.frame_count, 30);

    // Compare t=0 (video only), t=500ms (video + overlay), t=800ms (solid gap) against render-frame.
    for ticks in [
        0_i64,
        half_sec.as_i64(),
        FrameRate::FPS_30.frame_to_ticks(25).expect("f25").as_i64(),
    ] {
        let ref_name = format!("direct-ref-{ticks}.png");
        let ref_out = Command::new(zonda_bin())
            .args([
                "render-frame",
                "--t",
                &ticks.to_string(),
                "--project",
                &proj_str,
                "--composition",
                "comp-direct",
                "--out",
                &ref_name,
            ])
            .env_remove("HOME")
            .output()
            .expect("render-frame");
        assert!(ref_out.status.success());

        let ref_png = decode_png_bytes(
            &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join(&ref_name)).expect("read ref"),
        )
        .expect("decode ref");
        let decoded = decode_frame_at(&mp4_path, Ticks::new(ticks)).expect("decode mp4");
        let decoded_rgba = RgbaImageBuffer::new(
            decoded.width,
            decoded.height,
            decoded.to_rgba8().expect("to_rgba8"),
        )
        .expect("rgba");
        let metrics = compare_rgba_images(&ref_png, &decoded_rgba).expect("compare");
        assert!(
            metrics.psnr_db >= 32.0,
            "direct export frame t={ticks} PSNR {:.2} dB < 32.0 dB",
            metrics.psnr_db
        );
    }
}
