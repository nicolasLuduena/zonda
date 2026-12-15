use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, Clip, ColorRgba, Composition, CompositionKind, MAX_COPY_IMPORT_BYTES,
    MediaKind, MediaStorage, SmartMedia, Timeline, Track, TrackKind, Transform2D,
    init_project_in_dir, load_project_dir, save_project_dir, sha256_file,
};
use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks};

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
    file.write_all(&base).expect("write base mp4");
    file.write_all(&box_size.to_be_bytes())
        .expect("write free box size");
    file.write_all(b"free").expect("write free box tag");
    let final_len = base.len() as u64 + u64::from(box_size);
    file.set_len(final_len).expect("extend valid free box");
    file.sync_all().expect("sync large mp4");
}

fn run_zonda(args: &[&str], runtime_dir: &Path, config_dir: &Path) -> Output {
    let mut cmd = Command::new(zonda_bin());
    cmd.args(args);
    cmd.env("ZONDA_RUNTIME_DIR", runtime_dir);
    cmd.env("ZONDA_CONFIG_DIR", config_dir);
    cmd.output().expect("execute zonda")
}

#[test]
fn cli_v5_missing_media_relink_render_frame_and_consolidate_end_to_end() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("v5-e2e"),
        "V5 End to End",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    // Prepare a > 25 MB external video source referenced by PathReference.
    let ext_orig_dir = tmp.path().join("ext-orig");
    let ext_moved_dir = tmp.path().join("ext-moved");
    fs::create_dir_all(&ext_orig_dir).expect("mkdir orig");
    fs::create_dir_all(&ext_moved_dir).expect("mkdir moved");

    let orig_video = ext_orig_dir.join("scene01.mp4");
    write_large_valid_mp4(&orig_video, MAX_COPY_IMPORT_BYTES + 4096);
    let canonical_orig = fs::canonicalize(&orig_video).expect("canon orig");
    let sha_orig = sha256_file(&canonical_orig).expect("sha orig");
    let mtime_orig = fs::metadata(&canonical_orig)
        .expect("meta orig")
        .modified()
        .expect("mtime orig");
    #[cfg(unix)]
    let nlink_orig = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&canonical_orig).expect("meta orig").nlink()
    };

    project.media.insert(
        "media-scene01".to_string(),
        SmartMedia {
            id: "media-scene01".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: canonical_orig.to_string_lossy().into_owned(),
            sha256: sha_orig.clone(),
            size_bytes: fs::metadata(&canonical_orig).expect("meta").len(),
            width: 128,
            height: 96,
            duration: Some(Ticks::new(TICKS_PER_SECOND)),
        },
    );
    project.compositions.insert(
        "comp-v5".to_string(),
        Composition {
            id: "comp-v5".to_string(),
            name: "V5 Timed".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::new(TICKS_PER_SECOND),
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-1".to_string(),
                            name: "Scene 01".to_string(),
                            media_id: "media-scene01".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: Ticks::new(TICKS_PER_SECOND),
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
    save_project_dir(&project_dir, &project).expect("save project");
    let proj_str = project_dir.to_string_lossy().to_string();

    // Baseline render before moving the source file.
    let render_baseline = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--out",
            "baseline.png",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        render_baseline.status.success(),
        "baseline render-frame failed: {}",
        String::from_utf8_lossy(&render_baseline.stderr)
    );
    let baseline_png = fs::read(project_dir.join("exports").join("baseline.png"))
        .expect("read baseline png");

    // 1. Move external source file -> `zonda project open --json` & `zonda media status --json`
    //    succeed with zero panics and report structured MissingMedia.
    let moved_video = ext_moved_dir.join("scene01_relocated.mp4");
    fs::rename(&canonical_orig, &moved_video).expect("move video");

    let open_out = run_zonda(
        &["project", "open", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        open_out.status.success(),
        "zonda project open failed: {}",
        String::from_utf8_lossy(&open_out.stderr)
    );
    let open_json: Value = serde_json::from_slice(&open_out.stdout).expect("open json");
    let open_missing = open_json["missing_media"]
        .as_array()
        .expect("missing_media array");
    assert_eq!(open_missing.len(), 1);
    assert_eq!(open_missing[0]["media_id"].as_str(), Some("media-scene01"));
    assert_eq!(
        open_missing[0]["last_known_sha256"].as_str(),
        Some(sha_orig.as_str())
    );

    let status_out = run_zonda(
        &["media", "status", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).expect("status json");
    assert_eq!(
        status_json["missing_media"].as_array().map(Vec::len),
        Some(1)
    );

    // Rendering while missing fails gracefully (non-zero exit, no panic).
    let render_missing = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--out",
            "missing.png",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(!render_missing.status.success());

    // 2. Relink Missing Media via `zonda media relink --id media-scene01 --path <moved>`
    let moved_str = moved_video.to_string_lossy().to_string();
    let relink_out = run_zonda(
        &[
            "media",
            "relink",
            "--project",
            &proj_str,
            "--id",
            "media-scene01",
            "--path",
            &moved_str,
            "--json",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        relink_out.status.success(),
        "zonda media relink failed: {}",
        String::from_utf8_lossy(&relink_out.stderr)
    );
    let relink_json: Value = serde_json::from_slice(&relink_out.stdout).expect("relink json");
    assert_eq!(
        relink_json["missing_media"].as_array().map(Vec::len),
        Some(0)
    );
    assert_eq!(relink_json["relinked"].as_array().map(Vec::len), Some(1));

    // Render frame succeeds again with exact pixel equality to baseline!
    let render_relinked = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--out",
            "relinked.png",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        render_relinked.status.success(),
        "render-frame after relink failed: {}",
        String::from_utf8_lossy(&render_relinked.stderr)
    );
    let relinked_png = fs::read(project_dir.join("exports").join("relinked.png"))
        .expect("read relinked png");
    assert_eq!(relinked_png, baseline_png);

    // Verify Undo/Redo works on relink!
    let undo_out = run_zonda(&["undo", "--project", &proj_str], &runtime_dir, &config_dir);
    assert!(
        undo_out.status.success(),
        "undo failed: {}",
        String::from_utf8_lossy(&undo_out.stderr)
    );
    let status_after_undo = run_zonda(
        &["media", "status", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    let status_undo_json: Value =
        serde_json::from_slice(&status_after_undo.stdout).expect("status undo json");
    assert_eq!(
        status_undo_json["missing_media"].as_array().map(Vec::len),
        Some(1)
    );

    let redo_out = run_zonda(&["redo", "--project", &proj_str], &runtime_dir, &config_dir);
    assert!(
        redo_out.status.success(),
        "redo failed: {}",
        String::from_utf8_lossy(&redo_out.stderr)
    );

    // 3. Consolidate Media Into Project via `zonda media consolidate --project <dir> --json`
    let consolidate_out = run_zonda(
        &["media", "consolidate", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        consolidate_out.status.success(),
        "zonda media consolidate failed: {}",
        String::from_utf8_lossy(&consolidate_out.stderr)
    );
    let cons_json: Value = serde_json::from_slice(&consolidate_out.stdout).expect("cons json");
    assert_eq!(cons_json["consolidated"].as_array().map(Vec::len), Some(1));

    // Verify zonda.json now uses project-relative `assets/...`, zero hardlinks, zero symlinks,
    // and original source SHA-256 and mtime are untouched.
    let (_, consolidated_doc) = load_project_dir(&project_dir).expect("reload consolidated doc");
    let cons_media = consolidated_doc
        .media
        .get("media-scene01")
        .expect("consolidated media");
    assert!(cons_media.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert!(matches!(
        cons_media.storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));
    let asset_on_disk = project_dir.join(&cons_media.asset_path);
    assert!(asset_on_disk.is_file());
    assert!(
        !fs::symlink_metadata(&asset_on_disk)
            .expect("lstat asset")
            .file_type()
            .is_symlink(),
        "consolidated asset must not be a symlink"
    );
    assert_eq!(sha256_file(&moved_video).expect("src sha after"), sha_orig);
    assert_eq!(
        fs::metadata(&moved_video)
            .expect("src meta after")
            .modified()
            .expect("src mtime after"),
        mtime_orig
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&moved_video).expect("src meta").nlink(),
            nlink_orig,
            "original source must not be hardlinked"
        );
        assert_ne!(
            fs::metadata(&moved_video).expect("src meta").ino(),
            fs::metadata(&asset_on_disk).expect("asset meta").ino(),
            "consolidated asset must have a distinct inode"
        );
    }

    // 4. Delete the original external source file completely -> Project stays renderable!
    fs::remove_file(&moved_video).expect("delete original external file");

    let status_final = run_zonda(
        &["media", "status", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
    );
    assert!(status_final.status.success());
    let final_status_json: Value =
        serde_json::from_slice(&status_final.stdout).expect("final status json");
    assert_eq!(
        final_status_json["missing_media"].as_array().map(Vec::len),
        Some(0)
    );

    let render_after_delete = run_zonda(
        &[
            "render-frame",
            "--t",
            "0",
            "--project",
            &proj_str,
            "--out",
            "consolidated.png",
        ],
        &runtime_dir,
        &config_dir,
    );
    assert!(
        render_after_delete.status.success(),
        "render-frame after deleting original external file failed: {}",
        String::from_utf8_lossy(&render_after_delete.stderr)
    );
    let consolidated_png = fs::read(project_dir.join("exports").join("consolidated.png"))
        .expect("read consolidated png");
    assert_eq!(consolidated_png, baseline_png);

    // Stop auto-spawned daemon cleanly before TempDir cleanup.
    let _ = run_zonda(&["daemon", "stop"], &runtime_dir, &config_dir);
}
