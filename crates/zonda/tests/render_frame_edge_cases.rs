use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME, Layer, LayerKind,
    MAX_COPY_IMPORT_BYTES, MediaStorage, Page, Timeline, Track, TrackKind, Transform2D,
    init_project_in_dir, load_project_dir, save_project_dir, sha256_file,
};
use zonda_render::decode_png_bytes;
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

fn golden_frame_path(ticks: i64) -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join(format!("v1_render_frame_t{ticks}_golden.png"))
}

fn write_large_valid_mp4(dst: &Path, target_min_bytes: u64) {
    let base = fs::read(fixture_bt709_mp4()).expect("read fixture mp4");
    let extra_needed = target_min_bytes.saturating_sub(base.len() as u64).max(16);
    let box_size = u32::try_from(extra_needed).expect("box size fits u32");

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)
        .expect("create large mp4");
    file.write_all(&base).expect("write base");
    file.write_all(&box_size.to_be_bytes()).expect("box size");
    file.write_all(b"free").expect("free tag");
    file.set_len(base.len() as u64 + u64::from(box_size))
        .expect("set_len");
    file.sync_all().expect("sync");
}

#[test]
fn render_frame_supports_static_fast_path_timeline_gaps_and_path_referenced_large_videos() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("edge-proj");
    let (canonical_dir, _) =
        init_project_in_dir(&project_dir, "Edge V1", "2026-12-15T10:00:00Z").expect("init");
    let proj_str = canonical_dir.to_string_lossy().to_string();

    // 1. Import a >25 MiB video on /tmp (PathReference on non-reflink FS) hermetically without HOME.
    let large_mp4 = tmp.path().join("big_video.mp4");
    write_large_valid_mp4(&large_mp4, MAX_COPY_IMPORT_BYTES + 4096);
    let sha_before = sha256_file(&large_mp4).expect("sha before");

    let import_vid = Command::new(zonda_bin())
        .args([
            "import",
            large_mp4.to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-big",
        ])
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .expect("import large video");
    assert!(
        import_vid.status.success(),
        "import large video failed: {}",
        String::from_utf8_lossy(&import_vid.stderr)
    );
    assert_eq!(sha256_file(&large_mp4).expect("sha after"), sha_before);

    // Also import a small PNG for the static fast-path check.
    let import_img = Command::new(zonda_bin())
        .args([
            "import",
            fixture_quad_png().to_string_lossy().as_ref(),
            "--project",
            &proj_str,
            "--id",
            "media-quad",
        ])
        .env_remove("HOME")
        .output()
        .expect("import image");
    assert!(import_img.status.success());

    let (_, mut doc) = load_project_dir(&canonical_dir).expect("load");
    let big_media = doc.media.get("media-big").expect("media-big");
    assert!(matches!(
        big_media.storage,
        MediaStorage::PathReference | MediaStorage::ReflinkedAsset
    ));

    let half_sec = Ticks::from_millis(500).expect("500ms");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    // Timed composition: clip covers [0.0s, 0.5s), leaving [0.5s, 1.0s) as a gap with background (15, 30, 45).
    doc.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(15, 30, 45, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-1".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "First Half".to_string(),
                            media_id: "media-big".to_string(),
                            timeline_in: Ticks::ZERO,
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
                    }],
                },
            },
        },
    );

    // Static composition for t = 0 fast path.
    doc.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "P1".to_string(),
                    width: 32,
                    height: 32,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "l1".to_string(),
                        name: "Quad".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 16.0,
                            y: 16.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    save_project_dir(&canonical_dir, &doc).expect("save");

    // A. Render t = 0 from the large PathReference/ReflinkedAsset video -> matches golden pixel-for-pixel!
    let out_vid = Command::new(zonda_bin())
        .args([
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--composition",
            "comp-timed",
            "--out",
            "big-t0.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("render big video t=0");
    assert!(
        out_vid.status.success(),
        "render big video failed: {}",
        String::from_utf8_lossy(&out_vid.stderr)
    );
    let rendered_big = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("big-t0.png")).expect("read png"),
    )
    .expect("decode");
    let golden_t0 =
        decode_png_bytes(&fs::read(golden_frame_path(0)).expect("read golden")).expect("decode");
    assert_eq!(rendered_big.pixels, golden_t0.pixels);

    // B. Render t = 500ms (inside timeline gap) -> solid background (15, 30, 45, 255).
    let out_gap = Command::new(zonda_bin())
        .args([
            "render-frame",
            "--t",
            &half_sec.as_i64().to_string(),
            "--project",
            &proj_str,
            "--composition",
            "comp-timed",
            "--out",
            "gap.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("render gap");
    assert!(out_gap.status.success());
    let gap_img = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("gap.png")).expect("read gap"),
    )
    .expect("decode gap");
    assert_eq!(&gap_img.pixels[0..4], &[15, 30, 45, 255]);

    // C. Render t = 0 on static composition fast path -> top-left quadrant is Red (220, 40, 40, 255).
    let out_static = Command::new(zonda_bin())
        .args([
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--composition",
            "comp-static",
            "--out",
            "static-t0.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("render static");
    assert!(out_static.status.success());
    let static_img = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("static-t0.png"))
            .expect("read static"),
    )
    .expect("decode static");
    assert_eq!(&static_img.pixels[0..4], &[220, 40, 40, 255]);

    // D. Passing both --composition and --deliverable fails cleanly.
    let conflict = Command::new(zonda_bin())
        .args([
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--composition",
            "comp-timed",
            "--deliverable",
            "d1",
        ])
        .env_remove("HOME")
        .output()
        .expect("render conflict");
    assert!(!conflict.status.success());

    // E. Multi-track composition referencing the SAME video media_id at two different source_in
    // offsets renders distinct frames side-by-side without clobbering GPU textures.
    let (_, mut doc2) = load_project_dir(&canonical_dir).expect("load doc2");
    doc2.compositions.insert(
        "comp-split".to_string(),
        Composition {
            id: "comp-split".to_string(),
            name: "Split".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 256,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![
                        Track {
                            id: "track-left".to_string(),
                            name: "Left".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-left".to_string(),
                                name: "Frame 0".to_string(),
                                media_id: "media-big".to_string(),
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
                            id: "track-right".to_string(),
                            name: "Right".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-right".to_string(),
                                name: "Frame 15".to_string(),
                                media_id: "media-big".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: half_sec,
                                source_in: half_sec,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D {
                                    x: 192.0,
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
    save_project_dir(&canonical_dir, &doc2).expect("save doc2");

    let split_out = Command::new(zonda_bin())
        .args([
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--composition",
            "comp-split",
            "--out",
            "split.png",
        ])
        .env_remove("HOME")
        .output()
        .expect("render split");
    assert!(
        split_out.status.success(),
        "render split failed: {}",
        String::from_utf8_lossy(&split_out.stderr)
    );
    let split_img = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("split.png")).expect("read split"),
    )
    .expect("decode split");
    // Pixel (16, 16) is top-left of frame 0 (Red); pixel (144, 16) is top-left of frame 15 (Yellow).
    let left_px = &split_img.pixels[(16 * 256 + 16) * 4..(16 * 256 + 16) * 4 + 4];
    let right_px = &split_img.pixels[(16 * 256 + 144) * 4..(16 * 256 + 144) * 4 + 4];
    assert_ne!(
        left_px, right_px,
        "two clips sharing media_id at different source_in must not clobber each other"
    );
}
