//! Ticket #180, end to end: `zonda import`, `zonda render-frame` and `zonda export --mp4` show
//! rotated and anamorphic clips the way a video player does. The clips are described in
//! `crates/zonda-media/tests/acceptance_media_orientation_and_cover_art.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    MediaKind, Timeline, Track, TrackKind, Transform2D, load_project_dir, save_project_dir,
};
use zonda_media::decode_frame_at;
use zonda_render::decode_png_bytes;
use zonda_time::{FrameRate, Rational, Ticks};

const CANVAS: u32 = 128;

const BLACK: char = '.';
const RED: char = 'R';
const LIME: char = 'G';
const BLUE: char = 'B';
const YELLOW: char = 'Y';

/// Fixture, display size, and displayed colours: top-left, top-right, bottom-left, bottom-right.
const CASES: [(&str, (u32, u32), [char; 4]); 5] = [
    ("media_rot90.mp4", (48, 64), [LIME, YELLOW, RED, BLUE]),
    ("media_rot180.mp4", (64, 48), [YELLOW, BLUE, LIME, RED]),
    ("media_rot270.mp4", (48, 64), [BLUE, RED, YELLOW, LIME]),
    ("media_sar43.mp4", (96, 48), [RED, LIME, BLUE, YELLOW]),
    ("media_sar43_rot90.mp4", (48, 96), [LIME, YELLOW, RED, BLUE]),
];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run_zonda(tmp: &TempDir, args: &[&str]) {
    let out = Command::new(env!("CARGO_BIN_EXE_zonda"))
        .args(args)
        .env("ZONDA_CONFIG_DIR", tmp.path().join("cfg"))
        .env("ZONDA_PROJECTS_DIR", tmp.path().join("projects"))
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("rt"))
        .output()
        .expect("execute zonda binary");
    assert!(
        out.status.success(),
        "zonda {args:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn classify(rgba: &[u8]) -> char {
    match (rgba[0], rgba[1], rgba[2]) {
        (..=60, ..=60, ..=60) => BLACK,
        (180.., ..=80, ..=80) => RED,
        (..=80, 180.., ..=80) => LIME,
        (..=80, ..=80, 180..) => BLUE,
        (180.., 180.., ..=80) => YELLOW,
        _ => '?',
    }
}

/// Checks a `CANVAS` x `CANVAS` picture of the clip centred at its natural size: the quads reach
/// their corners, and the background starts right outside of them.
fn assert_clip_on_canvas(pixels: &[u8], display: (u32, u32), quads: [char; 4], label: &str) {
    let canvas = CANVAS as usize;
    let at = |x: usize, y: usize| classify(&pixels[(y * canvas + x) * 4..][..4]);
    let (w, h) = (display.0 as usize, display.1 as usize);
    let (left, top) = ((canvas - w) / 2, (canvas - h) / 2);
    let (right, bottom) = (left + w - 1, top + h - 1);

    for (dx, dy) in [(3, 3), (w / 4, h / 4), (w * 3 / 8, h * 3 / 8)] {
        let seen = [
            at(left + dx, top + dy),
            at(right - dx, top + dy),
            at(left + dx, bottom - dy),
            at(right - dx, bottom - dy),
        ];
        assert_eq!(seen, quads, "{label}: {dx},{dy} px inside each corner");
    }
    let (mid_x, mid_y) = (canvas / 2 - 8, canvas / 2 - 8);
    let outside = [
        at(left - 4, mid_y),
        at(right + 4, mid_y),
        at(mid_x, top - 4),
        at(mid_x, bottom + 4),
    ];
    assert_eq!(outside, [BLACK; 4], "{label}: background around the clip");
}

#[test]
fn render_frame_and_mp4_export_show_clips_in_display_orientation() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("phone-clips");
    let project_arg = project_dir.to_string_lossy().into_owned();
    run_zonda(
        &tmp,
        &["project", "new", "Phone Clips", "--dir", &project_arg],
    );

    let third_frame = FrameRate::FPS_30.frame_to_ticks(3).expect("frame 3");
    let duration = FrameRate::FPS_30.frame_to_ticks(6).expect("6 frames");
    for (idx, (name, display, quads)) in CASES.into_iter().enumerate() {
        let media_id = format!("media-{idx}");
        let source = fixture(name).to_string_lossy().into_owned();
        run_zonda(
            &tmp,
            &[
                "import",
                &source,
                "--project",
                &project_arg,
                "--id",
                &media_id,
            ],
        );
        let (dir, mut project) = load_project_dir(&project_dir).expect("load project");
        let media = &project.media[&media_id];
        assert_eq!(media.kind, MediaKind::Video, "{name}");
        assert_eq!(
            (media.width, media.height),
            display,
            "{name}: imported size"
        );

        let comp_id = format!("comp-{idx}");
        let deliverable_id = format!("cut-{idx}");
        project.compositions.insert(
            comp_id.clone(),
            Composition {
                id: comp_id.clone(),
                name: name.to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: CANVAS,
                        height: CANVAS,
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
                                media_id,
                                timeline_in: Ticks::ZERO,
                                duration,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 64.0,
                                    y: 64.0,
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
        project.deliverables.insert(
            deliverable_id.clone(),
            Deliverable {
                id: deliverable_id.clone(),
                name: name.to_string(),
                composition_id: comp_id,
                format: ExportFormat::Mp4,
                width: CANVAS,
                height: CANVAS,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&dir, &project).expect("save project");
        let exports = dir.join(EXPORTS_DIR_NAME);

        let png_name = format!("frame-{idx}.png");
        run_zonda(
            &tmp,
            &[
                "render-frame",
                "--t",
                &third_frame.as_i64().to_string(),
                "--project",
                &project_arg,
                "--deliverable",
                &deliverable_id,
                "--out",
                &png_name,
            ],
        );
        let png = decode_png_bytes(&fs::read(exports.join(&png_name)).expect("read PNG"))
            .expect("decode PNG");
        assert_eq!((png.width, png.height), (CANVAS, CANVAS));
        assert_clip_on_canvas(&png.pixels, display, quads, &format!("{name} render-frame"));

        let mp4_name = format!("cut-{idx}.mp4");
        run_zonda(
            &tmp,
            &[
                "export",
                "--mp4",
                "--project",
                &project_arg,
                "--deliverable",
                &deliverable_id,
                "--out",
                &mp4_name,
            ],
        );
        let exported =
            decode_frame_at(&exports.join(&mp4_name), third_frame).expect("decode exported MP4");
        assert_eq!((exported.width, exported.height), (CANVAS, CANVAS));
        assert_clip_on_canvas(
            &exported.to_rgba8().expect("frame to RGBA"),
            display,
            quads,
            &format!("{name} MP4 export"),
        );
    }
}
