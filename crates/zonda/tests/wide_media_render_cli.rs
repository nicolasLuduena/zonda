//! Clips that their sample aspect ratio makes wider than the renderer can load are rendered and
//! exported in the right shape.
//!
//! `tests/fixtures/media_wide_8k.mp4` (8192x4320 at 2:1) and `media_8k_sar43.mp4` (7680x4320 at
//! 4:3) hold one FFmpeg-made frame each, red on the left half and blue on the right half.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    Timeline, Track, TrackKind, Transform2D, init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, decode_frame_at, smart_media_import};
use zonda_render::decode_png_bytes;
use zonda_time::{FrameRate, Rational, Ticks};

const CANVAS: (u32, u32) = (160, 96);
/// Shrinks the longest side that a widened clip can have, 8192, to 128 canvas pixels.
const SCALE: f32 = 1.0 / 64.0;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .join("tests/fixtures")
        .join(name)
}

struct Cli(TempDir);

impl Cli {
    fn run(&self, args: &[&str]) {
        let out = Command::new(env!("CARGO_BIN_EXE_zonda"))
            .args(args)
            .env("ZONDA_CONFIG_DIR", self.0.path().join("config"))
            .env("ZONDA_PROJECTS_DIR", self.0.path().join("projects"))
            .env("ZONDA_RUNTIME_DIR", self.0.path().join("runtime"))
            .output()
            .expect("run zonda");
        assert!(
            out.status.success(),
            "zonda {args:?} failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Checks that the clip is centred, `width` x `height` large, and red and blue side by side.
fn assert_shape(rgba: &[u8], (width, height): (usize, usize), label: &str) {
    let (canvas_width, canvas_height) = (CANVAS.0 as usize, CANVAS.1 as usize);
    let pixel = |x: usize, y: usize| &rgba[(y * canvas_width + x) * 4..][..3];
    let is_red = |x, y| pixel(x, y)[0] > 128 && pixel(x, y)[2] < 100;
    let is_blue = |x, y| pixel(x, y)[2] > 128 && pixel(x, y)[0] < 100;

    let (middle_x, middle_y) = (canvas_width / 2, canvas_height / 2);
    let red = (0..canvas_width).filter(|x| is_red(*x, middle_y)).count();
    let blue = (0..canvas_width).filter(|x| is_blue(*x, middle_y)).count();
    let rows = (0..canvas_height).filter(|y| is_red(middle_x - 20, *y)).count();
    assert!(
        red.abs_diff(width / 2) <= 2 && blue.abs_diff(width / 2) <= 2,
        "{label}: {red} red and {blue} blue pixels side by side, expected {} each",
        width / 2
    );
    assert!(
        rows.abs_diff(height) <= 2,
        "{label}: {rows} rows, expected {height}"
    );
    assert!(is_red(middle_x - width / 2 + 3, middle_y), "{label}: left");
    assert!(is_blue(middle_x + width / 2 - 4, middle_y), "{label}: right");
}

#[test]
fn clips_wider_than_the_renderer_can_load_render_and_export_in_their_shape() {
    let cli = Cli(TempDir::new().expect("tempdir"));
    let (project_dir, mut project) =
        init_project_in_dir(&cli.0.path().join("wide"), "Wide", "2026-12-22T10:00:00Z")
            .expect("init project");
    let project_arg = project_dir.to_string_lossy().into_owned();
    let duration = FrameRate::FPS_30.frame_to_ticks(3).expect("3 frames");

    // The shapes are 16384:4320 and 10240:4320.
    for (id, name, shape) in [
        ("wide", "media_wide_8k.mp4", (128, 34)),
        ("sar43", "media_8k_sar43.mp4", (128, 54)),
    ] {
        let media = smart_media_import(&project_dir, &fixture(name), id, ImportOptions::default())
            .expect("import");
        project.media.insert(id.to_string(), media);
        let transform = Transform2D {
            x: CANVAS.0 as f32 / 2.0,
            y: CANVAS.1 as f32 / 2.0,
            scale_x: SCALE,
            scale_y: SCALE,
            rotation_deg: 0.0,
        };
        let timeline = Timeline {
            width: CANVAS.0,
            height: CANVAS.1,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            frame_rate: FrameRate::FPS_30,
            duration,
            tracks: vec![Track {
                id: "track".to_string(),
                name: "Video".to_string(),
                kind: TrackKind::Video,
                visible: true,
                clips: vec![Clip {
                    id: "clip".to_string(),
                    name: name.to_string(),
                    media_id: id.to_string(),
                    timeline_in: Ticks::ZERO,
                    duration,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    opacity: 1.0,
                    transform,
                }],
            }],
        };
        project.compositions.insert(
            id.to_string(),
            Composition {
                id: id.to_string(),
                name: name.to_string(),
                body: CompositionKind::Timed { timeline },
            },
        );
        project.deliverables.insert(
            id.to_string(),
            Deliverable {
                id: id.to_string(),
                name: name.to_string(),
                composition_id: id.to_string(),
                format: ExportFormat::Mp4,
                width: CANVAS.0,
                height: CANVAS.1,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&project_dir, &project).expect("save project");
        let target = ["--project", &project_arg, "--deliverable", id, "--out"];
        let exports = project_dir.join(EXPORTS_DIR_NAME);

        let png = format!("{id}.png");
        cli.run(&[&["render-frame", "--t", "0"], &target[..], &[&png]].concat());
        let frame = decode_png_bytes(&fs::read(exports.join(&png)).expect("read PNG"))
            .expect("decode PNG");
        assert_eq!((frame.width, frame.height), CANVAS);
        assert_shape(&frame.pixels, shape, &format!("{name} render-frame"));

        let mp4 = format!("{id}.mp4");
        cli.run(&[&["export", "--mp4"], &target[..], &[&mp4]].concat());
        let frame = decode_frame_at(&exports.join(&mp4), Ticks::ZERO).expect("decode export");
        assert_eq!((frame.width, frame.height), CANVAS);
        let rgba = frame.to_rgba8().expect("frame to RGBA");
        assert_shape(&rgba, shape, &format!("{name} MP4 export"));
    }
}
