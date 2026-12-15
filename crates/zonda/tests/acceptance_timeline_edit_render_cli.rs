use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME, EvaluatedLayer, MediaKind,
    PROJECT_FILE_NAME, Timeline, Track, TrackKind, Transform2D, eval, load_project_dir,
    save_project_dir, sha256_file,
};
use zonda_proto::{Command as ProtoCommand, RippleDeleteTarget, Transaction};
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

fn run_zonda(args: &[&str], runtime_dir: &Path, config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_RUNTIME_DIR", runtime_dir)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .output()
        .expect("execute zonda binary")
}

#[test]
fn cli_split_trim_ripple_delete_reflects_in_eval_and_render_frame_and_undoes_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("v2-edit-render");

    // Copy fixture to an external source dir so we verify source media is never mutated.
    let src_dir = tmp.path().join("source-media");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    let src_video = src_dir.join("bt709_quads.mp4");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy fixture");
    let sha_before = sha256_file(&src_video).expect("sha before");
    let mtime_before = fs::metadata(&src_video)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let proj_str = project_dir.to_string_lossy().to_string();
    let new_out = run_zonda(
        &["project", "new", "V2 Edit Render", "--dir", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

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
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        import_out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    let imported = project.media.get("media-bt709").expect("imported media");
    assert_eq!(imported.kind, MediaKind::Video);
    let one_sec = Ticks::from_seconds(1).expect("1s");
    assert_eq!(
        imported.duration,
        Some(one_sec),
        "smart_media_import must persist exact probed video duration in zonda.json"
    );

    project.compositions.insert(
        "comp-video".to_string(),
        Composition {
            id: "comp-video".to_string(),
            name: "Main Cut".to_string(),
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
    save_project_dir(&canonical_dir, &project).expect("save timed project");
    let pre_edit_bytes = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("pre-edit bytes");

    // Apply split (at frame 10 = 235_200_000) -> trim (right half head trimmed to frame 15 = 352_800_000)
    // -> ripple-delete (delete clip-main [0, 235_200_000), shifting clip-right left to [117_600_000, 470_400_000)).
    let f10 = Ticks::new(235_200_000);
    let f15 = Ticks::new(352_800_000);
    let f25 = Ticks::new(588_000_000);
    let f5 = Ticks::new(117_600_000);

    let tx = Transaction::new(
        "Split, trim, and ripple-delete",
        vec![
            ProtoCommand::SplitClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-main".to_string(),
                split_at: f10,
                new_clip_id: "clip-right".to_string(),
                new_clip_name: Some("Trimmed Tail".to_string()),
            },
            ProtoCommand::TrimClip {
                composition_id: "comp-video".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-right".to_string(),
                timeline_in: f15,
                duration: one_sec.checked_sub(f15).expect("15 frames"),
                source_in: f15,
            },
            ProtoCommand::RippleDelete {
                composition_id: "comp-video".to_string(),
                target: RippleDeleteTarget::Clip {
                    track_id: "track-v1".to_string(),
                    clip_id: "clip-main".to_string(),
                },
            },
        ],
    )
    .expect("tx");
    let tx_json = tx.to_json_pretty().expect("tx json");

    let apply_out = run_zonda(
        &["tx", "apply", "--project", &proj_str, "--inline", &tx_json],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        apply_out.status.success(),
        "zonda tx apply failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&apply_out.stdout),
        String::from_utf8_lossy(&apply_out.stderr)
    );

    // Verify pure eval(doc, t) resolves the expected post-edit source frames at exact ticks.
    let (_, edited_doc) = load_project_dir(&canonical_dir).expect("reload edited");
    let gap_frame = eval(&edited_doc, "comp-video", Ticks::ZERO).expect("eval gap");
    assert!(gap_frame.layers.is_empty(), "t=0 should be in leading gap");

    let eval_f5 = eval(&edited_doc, "comp-video", f5).expect("eval f5");
    assert_eq!(eval_f5.layers.len(), 1);
    match &eval_f5.layers[0] {
        EvaluatedLayer::Video(v) => {
            assert_eq!(v.clip_id, "clip-right");
            assert_eq!(v.source_time, f15);
        }
        other => panic!("expected video layer at f5, got {other:?}"),
    }

    let eval_f15 = eval(&edited_doc, "comp-video", f15).expect("eval f15");
    assert_eq!(eval_f15.layers.len(), 1);
    match &eval_f15.layers[0] {
        EvaluatedLayer::Video(v) => {
            assert_eq!(v.clip_id, "clip-right");
            assert_eq!(v.source_time, f25);
        }
        other => panic!("expected video layer at f15, got {other:?}"),
    }

    // Verify `zonda render-frame --t` outputs match the committed source-frame BT.709 goldens pixel-for-pixel.
    for (timeline_tick, expected_source_tick) in [(f5.as_i64(), f15.as_i64()), (f15.as_i64(), f25.as_i64())] {
        let tick_str = timeline_tick.to_string();
        let out_name = format!("post-edit-{timeline_tick}.png");
        let render_out = run_zonda(
            &[
                "render-frame",
                "--t",
                &tick_str,
                "--project",
                &proj_str,
                "--composition",
                "comp-video",
                "--out",
                &out_name,
            ],
            &runtime_dir,
            &config_dir,
            &projects_dir,
        );
        assert!(
            render_out.status.success(),
            "render-frame --t {timeline_tick} failed:\nstderr:\n{}",
            String::from_utf8_lossy(&render_out.stderr)
        );
        let actual = decode_png_bytes(
            &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join(&out_name)).expect("read png"),
        )
        .expect("decode actual");
        let golden = decode_png_bytes(
            &fs::read(golden_frame_path(expected_source_tick)).expect("read golden"),
        )
        .expect("decode golden");
        assert_eq!(
            actual.pixels, golden.pixels,
            "post-edit render-frame --t {timeline_tick} must match source frame {expected_source_tick} golden"
        );
    }

    // Undo via CLI restores byte-identical pre-edit zonda.json and t=0 renders frame 0 golden again.
    let undo_out = run_zonda(
        &["undo", "--project", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        undo_out.status.success(),
        "zonda undo failed:\nstderr:\n{}",
        String::from_utf8_lossy(&undo_out.stderr)
    );
    let restored_bytes = fs::read(canonical_dir.join(PROJECT_FILE_NAME)).expect("restored bytes");
    assert_eq!(
        restored_bytes, pre_edit_bytes,
        "zonda undo must restore byte-identical zonda.json"
    );

    let render_t0 = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--composition",
            "comp-video",
            "--out",
            "restored-t0.png",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(render_t0.status.success());
    let actual_t0 = decode_png_bytes(
        &fs::read(canonical_dir.join(EXPORTS_DIR_NAME).join("restored-t0.png")).expect("read t0"),
    )
    .expect("decode t0");
    let golden_t0 =
        decode_png_bytes(&fs::read(golden_frame_path(0)).expect("read golden 0")).expect("golden 0");
    assert_eq!(actual_t0.pixels, golden_t0.pixels);

    // Stop the auto-spawned daemon cleanly before tempdir cleanup.
    let _ = run_zonda(
        &["daemon", "stop"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );

    // External source video must never be mutated.
    assert_eq!(sha256_file(&src_video).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&src_video)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );
}
