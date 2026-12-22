use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME, MediaKind, MediaStorage,
    Timeline, Track, TrackKind, Transform2D, load_project_dir, save_project_dir, sha256_file,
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
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn golden_frame_path(ticks: i64) -> PathBuf {
    repo_root()
        .join("tests")
        .join("snapshots")
        .join(format!("v1_render_frame_t{ticks}_golden.png"))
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

#[test]
fn cli_render_frame_decodes_video_at_multiple_ticks_and_matches_bt709_goldens_pixel_for_pixel() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("v1-video-tracer");

    // Copy fixture to an external source dir so we verify source immutability.
    let src_dir = tmp.path().join("source-video");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    let src_video = src_dir.join("bt709_quads.mp4");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy mp4 fixture");
    let sha_before = sha256_file(&src_video).expect("sha before");
    let mtime_before = fs::metadata(&src_video)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    // 1. Create project via CLI.
    let proj_str = project_dir.to_string_lossy().to_string();
    let new_out = run_zonda(
        &["project", "new", "V1 Video Tracer", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    // 2. Import the video via `zonda import`.
    let src_str = src_video.to_string_lossy().to_string();
    let import_out = run_zonda(
        &[
            "import",
            &src_str,
            "--project",
            &proj_str,
            "--id",
            "media-bt709",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_out.status.success(),
        "zonda import video failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&import_out.stdout),
        String::from_utf8_lossy(&import_out.stderr)
    );

    // Verify source file was NOT mutated.
    assert_eq!(sha256_file(&src_video).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&src_video)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    // 3. Wire a single-track timed Composition in zonda.json.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    let imported = project
        .media
        .get("media-bt709")
        .expect("imported video smart media");
    assert_eq!(imported.kind, MediaKind::Video);
    assert_eq!(imported.storage, MediaStorage::CopiedAsset);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Main Video".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-main".to_string(),
                            name: "BT.709 Quads".to_string(),
                            media_id: "media-bt709".to_string(),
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
    save_project_dir(&canonical_dir, &project).expect("save project");

    // 4. Render frames at three distinct timestamps (frame 0, frame 15, frame 25) and compare
    // pixel-for-pixel against committed same-format BT.709 PNG goldens.
    let mut rendered_buffers = Vec::new();
    for ticks in [0_i64, 352_800_000_i64, 588_000_000_i64] {
        let ticks_str = ticks.to_string();
        let out_name = format!("frame-{ticks}.png");
        let render_out = run_zonda(
            &[
                "render-frame",
                "--t",
                &ticks_str,
                "--project",
                &proj_str,
                "--composition",
                "comp-video",
                "--out",
                &out_name,
            ],
            &config_dir,
            &projects_dir,
        );
        assert!(
            render_out.status.success(),
            "zonda render-frame --t {ticks} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&render_out.stdout),
            String::from_utf8_lossy(&render_out.stderr)
        );

        let png_path = canonical_dir.join(EXPORTS_DIR_NAME).join(&out_name);
        assert!(png_path.is_file(), "expected output PNG at {}", png_path.display());

        let actual = decode_png_bytes(&fs::read(&png_path).expect("read rendered png"))
            .expect("decode rendered png");
        let golden =
            decode_png_bytes(&fs::read(golden_frame_path(ticks)).expect("read golden png"))
                .expect("decode golden png");

        assert_eq!(actual.width, golden.width);
        assert_eq!(actual.height, golden.height);
        assert_eq!(
            actual.pixels, golden.pixels,
            "zonda render-frame --t {ticks} must match committed BT.709 golden pixel-for-pixel"
        );
        rendered_buffers.push(actual.pixels);
    }

    // Sanity check: the three rendered timestamps are genuinely distinct frames.
    assert_ne!(rendered_buffers[0], rendered_buffers[1]);
    assert_ne!(rendered_buffers[1], rendered_buffers[2]);
    assert_ne!(rendered_buffers[0], rendered_buffers[2]);
}

#[test]
fn cli_render_frame_rejects_negative_ticks_traversal_and_corrupt_media_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("adv-render-frame");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Adv Render", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    let assert_clean_failure = |out: &Output, label: &str| {
        assert!(
            !out.status.success(),
            "{label} should have failed, stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("panicked at"),
            "{label} panicked:\n{stderr}"
        );
        assert!(!stderr.trim().is_empty(), "{label} printed empty stderr");
    };

    // 1. Negative tick `--t -1`.
    let neg_out = run_zonda(
        &["render-frame", "--t", "-1", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&neg_out, "negative --t");

    // 2. Traversal `--out ../escape.png`.
    let trav_out = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--out",
            "../escape.png",
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&trav_out, "traversal --out");
    assert!(!project_dir.join("escape.png").exists());

    // 3. Corrupt video file on `zonda import`.
    let bad_mp4 = tmp.path().join("corrupt.mp4");
    fs::write(&bad_mp4, b"corrupt mp4 bytes").expect("write corrupt");
    let bad_import = run_zonda(
        &[
            "import",
            bad_mp4.to_string_lossy().as_ref(),
            "--project",
            &proj_str,
        ],
        &config_dir,
        &projects_dir,
    );
    assert_clean_failure(&bad_import, "import corrupt mp4");
}
