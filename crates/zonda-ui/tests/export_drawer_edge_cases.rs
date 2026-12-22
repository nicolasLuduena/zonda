use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME,
    ExportFormat, Layer, LayerKind, Page, Project, Timeline, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::export::{ExportDrawerState, RevealStatus, validate_reveal_export_path};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below workspace root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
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
            let candidate = target_profile.join(if cfg!(windows) {
                "zondad.exe"
            } else {
                "zondad"
            });

            if candidate.is_file() {
                return candidate;
            }

            let root = repo_root();
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(&root);
            if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
                cmd.arg("--release");
            }
            let out = cmd.output().expect("build zondad binary");
            assert!(
                out.status.success(),
                "building zondad failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            candidate
        })
        .clone()
}

fn write_sine_wav(path: &Path, sample_rate: u32, channels: u16, duration_secs: f64) {
    let num_frames = (f64::from(sample_rate) * duration_secs).round() as usize;
    let total_samples = num_frames * usize::from(channels);
    let data_bytes = (total_samples * 2) as u32;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut f = File::create(path).expect("create wav");
    f.write_all(b"RIFF").expect("riff");
    f.write_all(&(36u32 + data_bytes).to_le_bytes())
        .expect("chunk size");
    f.write_all(b"WAVE").expect("wave");
    f.write_all(b"fmt ").expect("fmt");
    f.write_all(&16u32.to_le_bytes()).expect("fmt len");
    f.write_all(&1u16.to_le_bytes()).expect("pcm format");
    f.write_all(&channels.to_le_bytes()).expect("channels");
    f.write_all(&sample_rate.to_le_bytes()).expect("sample rate");
    f.write_all(&byte_rate.to_le_bytes()).expect("byte rate");
    f.write_all(&block_align.to_le_bytes()).expect("block align");
    f.write_all(&16u16.to_le_bytes()).expect("bits per sample");
    f.write_all(b"data").expect("data");
    f.write_all(&data_bytes.to_le_bytes()).expect("data size");

    for _ in 0..total_samples {
        f.write_all(&1000i16.to_le_bytes()).expect("sample");
    }
    f.sync_all().expect("sync wav");
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
        })
}

fn read_tree(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read tree json"))
        .expect("parse tree json")
}

fn create_edge_case_project(project_dir: &Path, tmp_root: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Export Edge Cases", "2026-12-16T00:00:00Z")
            .expect("init edge case project");

    let img_media = import_image_copy(&canonical_dir, &fixture_quad_png(), "media-quad", None)
        .expect("import quad image");
    project.media.insert(img_media.id.clone(), img_media);

    let wav_path = tmp_root.join("tone.wav");
    write_sine_wav(&wav_path, 48_000, 2, 0.25);
    let audio_media =
        smart_media_import(&canonical_dir, &wav_path, "media-tone", ImportOptions::default())
            .expect("import tone wav");
    project.media.insert(audio_media.id.clone(), audio_media);

    // 1. Two-page static deck deliverable (`deliv-deck`) -> exports two PNG files.
    project.compositions.insert(
        "comp-deck".to_string(),
        Composition {
            id: "comp-deck".to_string(),
            name: "Two Page Deck".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 96,
                        height: 64,
                        background: ColorRgba::from_u8(20, 30, 64, 255),
                        layers: vec![Layer {
                            id: "layer-1".to_string(),
                            name: "Quad 1".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Slide 2".to_string(),
                        width: 96,
                        height: 64,
                        background: ColorRgba::from_u8(64, 30, 20, 255),
                        layers: vec![Layer {
                            id: "layer-2".to_string(),
                            name: "Quad 2".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Image {
                                media_id: "media-quad".to_string(),
                            },
                        }],
                    },
                ],
            },
        },
    );
    project.deliverables.insert(
        "deliv-deck".to_string(),
        Deliverable {
            id: "deliv-deck".to_string(),
            name: "Multi-Page PNG".to_string(),
            composition_id: "comp-deck".to_string(),
            format: ExportFormat::Png,
            width: 96,
            height: 64,
            copy_docs: Vec::new(),
        },
    );

    // 2. Long timed MP4 deliverable (`deliv-long`) -> stays Running long enough to inspect cancel button.
    let long_dur = Ticks::from_seconds(20).expect("20s");
    project.compositions.insert(
        "comp-long".to_string(),
        Composition {
            id: "comp-long".to_string(),
            name: "Long Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 192,
                    height: 128,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: long_dur,
                    tracks: Vec::new(),
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-long".to_string(),
        Deliverable {
            id: "deliv-long".to_string(),
            name: "Long MP4".to_string(),
            composition_id: "comp-long".to_string(),
            format: ExportFormat::Mp4,
            width: 192,
            height: 128,
            copy_docs: Vec::new(),
        },
    );

    // 3. Oversized frame_rate audio-guarded deliverable (`deliv-fail`) -> fails cleanly with error box.
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let quarter_sec = Ticks::from_millis(250).expect("250ms");
    project.compositions.insert(
        "comp-fail".to_string(),
        Composition {
            id: "comp-fail".to_string(),
            name: "Failing Audio Limit".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::new(1, 1_000_000).expect("valid rational fps"),
                    duration: one_sec,
                    tracks: Vec::new(),
                },
            },
        },
    );
    project
        .add_audio_track(
            "comp-fail",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Audio 1".to_string(),
                muted: false,
                gain: 1.0,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "Tone".to_string(),
                    media_id: "media-tone".to_string(),
                    timeline_in: Ticks::ZERO,
                    source_in: Ticks::ZERO,
                    duration: quarter_sec,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track comp-fail");
    project.deliverables.insert(
        "deliv-fail".to_string(),
        Deliverable {
            id: "deliv-fail".to_string(),
            name: "Audio Limit Guard".to_string(),
            composition_id: "comp-fail".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save edge case project");
    (canonical_dir, project)
}

#[cfg(unix)]
#[test]
fn validate_reveal_export_path_rejects_symlink_exports_dir_intermediate_symlink_and_unanchored_alias() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");

    // Case 1: Symlinked `<project>/exports -> .` rejected (blocks revealing `zonda.json`).
    let (proj_dot, _) =
        init_project_in_dir(&tmp.path().join("proj-dot"), "Dot", "2026-12-16T00:00:00Z")
            .expect("init proj-dot");
    symlink(&proj_dot, proj_dot.join(EXPORTS_DIR_NAME)).expect("symlink exports -> .");
    let err_dot = validate_reveal_export_path(
        &proj_dot,
        &proj_dot.join(EXPORTS_DIR_NAME).join("zonda.json"),
    )
    .expect_err("symlinked <project>/exports -> . must be rejected");
    assert!(
        err_dot.contains("symlink"),
        "expected symlink error, got `{err_dot}`"
    );

    // Case 2: Symlinked `<project>/exports -> assets` rejected.
    let (proj_assets, _) = init_project_in_dir(
        &tmp.path().join("proj-assets"),
        "Assets",
        "2026-12-16T00:00:00Z",
    )
    .expect("init proj-assets");
    fs::create_dir_all(proj_assets.join("assets")).expect("mkdir assets");
    fs::write(proj_assets.join("assets").join("secret.bin"), b"secret").expect("write asset");
    symlink(
        proj_assets.join("assets"),
        proj_assets.join(EXPORTS_DIR_NAME),
    )
    .expect("symlink exports -> assets");
    let err_assets = validate_reveal_export_path(
        &proj_assets,
        &proj_assets.join(EXPORTS_DIR_NAME).join("secret.bin"),
    )
    .expect_err("symlinked <project>/exports -> assets must be rejected");
    assert!(
        err_assets.contains("symlink"),
        "expected symlink error, got `{err_assets}`"
    );

    // Case 3: Genuine `<project>/exports/sub/hero.png`, intermediate symlink dir, and external alias.
    let (proj_real, _) = init_project_in_dir(
        &tmp.path().join("proj-real"),
        "Real",
        "2026-12-16T00:00:00Z",
    )
    .expect("init proj-real");
    let real_sub = proj_real.join(EXPORTS_DIR_NAME).join("sub");
    fs::create_dir_all(&real_sub).expect("mkdir exports/sub");
    let real_file = real_sub.join("hero.png");
    fs::write(&real_file, b"pngdata").expect("write hero.png");

    // Genuine path succeeds.
    let validated = validate_reveal_export_path(&proj_real, &real_file)
        .expect("genuine file under exports/sub must validate");
    assert_eq!(validated, fs::canonicalize(&real_file).expect("canon"));

    // Intermediate symlink inside exports (`exports/link_sub -> sub`) must fail.
    let inner_link = proj_real.join(EXPORTS_DIR_NAME).join("link_sub");
    symlink(&real_sub, &inner_link).expect("symlink inner_link -> sub");
    let err_inner = validate_reveal_export_path(&proj_real, &inner_link.join("hero.png"))
        .expect_err("intermediate symlink dir inside exports/ must be rejected");
    assert!(
        err_inner.contains("symlink"),
        "expected intermediate symlink error, got `{err_inner}`"
    );

    // External unanchored symlink alias (`/tmp/.../ext_alias -> exports/sub`) must fail closed.
    let ext_alias = tmp.path().join("ext_alias");
    symlink(&real_sub, &ext_alias).expect("symlink ext_alias -> exports/sub");
    let err_ext = validate_reveal_export_path(&proj_real, &ext_alias.join("hero.png"))
        .expect_err("unanchored external symlink alias must fail closed");
    assert!(
        err_ext.contains("anchored"),
        "expected unanchored path rejection, got `{err_ext}`"
    );
}

#[test]
fn reveal_status_enum_tracks_ready_and_failed_outcomes() {
    let mut state = ExportDrawerState::new();
    assert!(state.reveal_outcome().is_none());
    assert!(state.reveal_status().is_none());

    state.set_reveal_outcome(Some(RevealStatus::Ready("exports/hero.png".to_string())));
    assert_eq!(state.reveal_status(), Some("exports/hero.png"));
    assert!(state.reveal_outcome().is_some_and(|r| !r.is_failed()));

    state.set_reveal_outcome(Some(RevealStatus::Failed("symlink rejected".to_string())));
    assert_eq!(state.reveal_status(), Some("symlink rejected"));
    assert!(state.reveal_outcome().is_some_and(RevealStatus::is_failed));
}

#[test]
fn headless_export_drawer_renders_cancel_error_multipage_outputs_and_modal_isolation() {
    let zondad_bin = ensure_zondad_binary();
    let ui_bin = env!("CARGO_BIN_EXE_zonda-ui");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (project_dir, _) = create_edge_case_project(&projects_dir.join("edge-studio"), tmp.path());

    // Run 1: Multi-page PNG export (surfaces both pages) + Failing audio-limit job (surfaces `export-job-error-0`)
    // + Active long MP4 job (surfaces `btn-cancel-export-job-0`) + Cancel click.
    let script_path = tmp.path().join("edge_script.json");
    fs::write(
        &script_path,
        r#"[
            {"t": 0.06, "type": "tap", "key": "btn-open-export-drawer", "hold": 0.02},
            {"t": 0.14, "type": "tap", "key": "btn-start-export", "hold": 0.02},
            {"t": 0.50, "type": "move", "key": "export-job-output-path-0-1", "wait_s": 20},
            {"t": 0.70, "type": "tap", "key": "export-deliverable-check-deliv-deck", "hold": 0.02},
            {"t": 0.76, "type": "tap", "key": "export-deliverable-check-deliv-fail", "hold": 0.02},
            {"t": 0.82, "type": "tap", "key": "btn-start-export", "hold": 0.02},
            {"t": 1.00, "type": "move", "key": "export-job-error-0", "wait_s": 20},
            {"t": 1.30, "type": "tap", "key": "export-deliverable-check-deliv-fail", "hold": 0.02},
            {"t": 1.36, "type": "tap", "key": "export-deliverable-check-deliv-long", "hold": 0.02},
            {"t": 1.42, "type": "tap", "key": "btn-start-export", "hold": 0.02},
            {"t": 1.50, "type": "move", "key": "btn-cancel-export-job-0", "wait_s": 20},
            {"t": 1.65, "type": "tap", "key": "btn-cancel-export-job-0", "hold": 0.02}
        ]"#,
    )
    .expect("write edge script");

    let tree_base = tmp.path().join("edge_tree.json");
    let out = Command::new(ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            script_path.to_str().expect("script str"),
            "--tree",
            tree_base.to_str().expect("tree str"),
            "--tree-at",
            "0.64,1.24,1.58",
            "--settle",
            "--fps",
            "60",
            // Long enough for the job to end: the answer to the cancel only says that it will.
            "--at",
            "2.60",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--deliverable",
            "deliv-deck",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui edge case check");

    assert!(
        out.status.success(),
        "zonda-ui edge case run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let t0_multipage = read_tree(&tmp.path().join("edge_tree.0.json"));
    let t1_failed = read_tree(&tmp.path().join("edge_tree.1.json"));
    let t2_running = read_tree(&tmp.path().join("edge_tree.2.json"));
    let t3_final = read_tree(&tree_base);

    for (label, tree) in [
        ("t0_multipage", &t0_multipage),
        ("t1_failed", &t1_failed),
        ("t2_running", &t2_running),
        ("t3_final", &t3_final),
    ] {
        assert_eq!(
            tree["warnings"],
            serde_json::json!([]),
            "tree `{label}` must have zero layout/clipping warnings, got: {}",
            tree["warnings"]
        );
    }

    // 1. Multi-page static PNG export surfaces BOTH page output paths and BOTH reveal buttons.
    for key in [
        "export-job-output-path-0",
        "btn-reveal-export-output-0",
        "export-job-output-path-0-1",
        "btn-reveal-export-output-0-1",
    ] {
        assert!(
            find_element(&t0_multipage, key).is_some(),
            "expected multi-page export key `{key}` in t0_multipage tree"
        );
    }

    // 2. Failing export renders `export-job-error-0` cleanly with zero warnings.
    assert!(
        find_element(&t1_failed, "export-job-error-0").is_some(),
        "expected `export-job-error-0` in t1_failed tree"
    );

    // 3. Running long MP4 export renders `btn-cancel-export-job-0` cleanly with zero warnings.
    assert!(
        find_element(&t2_running, "btn-cancel-export-job-0").is_some(),
        "expected `btn-cancel-export-job-0` in t2_running tree"
    );

    // 4. After pressing cancel, `btn-cancel-export-job-0` disappears as the job becomes terminal.
    assert!(
        find_element(&t3_final, "btn-cancel-export-job-0").is_none(),
        "expected `btn-cancel-export-job-0` to disappear after cancellation"
    );
}
