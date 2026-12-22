use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, MediaKind, MediaStorage,
    MissingMediaReason, Page, SmartMedia, init_project_in_dir, inspect_missing_media,
    load_project_dir_with_diagnostics, probe_image_file, save_project_dir, sha256_bytes,
    sha256_file,
};

fn header_only_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&width.to_be_bytes());
    png.extend_from_slice(&height.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0]);
    png
}

fn write_sample_file(path: &Path, bytes: &[u8]) -> (String, u64) {
    fs::write(path, bytes).expect("write sample file");
    (sha256_bytes(bytes), bytes.len() as u64)
}

#[test]
fn loading_project_with_deleted_path_reference_succeeds_and_reports_missing_media_diagnostics() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("campaign"),
        "Missing Media Diagnostics",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    // Add a healthy copied asset inside assets/.
    let local_img = tmp.path().join("logo.png");
    fs::write(&local_img, include_bytes!("../../../tests/fixtures/a2_sample_quad.png"))
        .expect("write logo");
    let copied = zonda_doc::import_image_copy(&project_dir, &local_img, "media-logo", None)
        .expect("import logo");
    project.media.insert(copied.id.clone(), copied.clone());

    // Add an external PathReference video asset, then delete the backing file.
    let ext_video = tmp.path().join("external_broll.mp4");
    let (video_sha, video_size) = write_sample_file(&ext_video, b"synthetic-video-payload-v5");
    let canonical_ext = fs::canonicalize(&ext_video).expect("canonicalize ext video");
    let expected_path = canonical_ext.to_string_lossy().into_owned();

    project.media.insert(
        "media-broll".to_string(),
        SmartMedia {
            id: "media-broll".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: expected_path.clone(),
            sha256: video_sha.clone(),
            size_bytes: video_size,
            width: 1920,
            height: 1080,
            duration: None,
        },
    );

    // Add other project data (composition, deliverable, ext) that must remain preserved.
    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(16, 16, 20, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Hero".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );
    project
        .ext
        .insert("studio.note".to_string(), serde_json::json!("preserve me"));
    save_project_dir(&project_dir, &project).expect("save project");

    // Before deletion: zero missing media.
    let (_, _, missing_before) =
        load_project_dir_with_diagnostics(&project_dir).expect("load healthy project");
    assert!(missing_before.is_empty());

    // Delete the external PathReference file.
    fs::remove_file(&canonical_ext).expect("delete external file");

    // Loading must succeed with zero panics, report structured MissingMedia, and preserve all data.
    let (_, loaded, missing_after) =
        load_project_dir_with_diagnostics(&project_dir).expect("load with missing media");
    assert_eq!(loaded, project, "all project data must be preserved intact");
    assert_eq!(missing_after.len(), 1);

    let diag = &missing_after[0];
    assert_eq!(diag.media_id, "media-broll");
    assert_eq!(diag.kind, MediaKind::Video);
    assert_eq!(diag.storage, MediaStorage::PathReference);
    assert_eq!(diag.expected_path, expected_path);
    assert_eq!(diag.last_known_sha256, video_sha);
    assert_eq!(diag.last_known_size_bytes, video_size);
    assert_eq!(diag.reason, MissingMediaReason::NotFound);
}

#[cfg(unix)]
#[test]
fn inspect_missing_media_flags_symlinks_directories_and_missing_copied_assets() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("adversarial"),
        "Adversarial Media",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    let real_target = tmp.path().join("real.mp4");
    let (real_sha, real_size) = write_sample_file(&real_target, b"real-media-bytes");

    // 1. Symlink replacing a PathReference target -> UnsafePath.
    let symlink_path = tmp.path().join("linked.mp4");
    symlink(&real_target, &symlink_path).expect("create symlink");
    project.media.insert(
        "media-1-symlink".to_string(),
        SmartMedia {
            id: "media-1-symlink".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: symlink_path.to_string_lossy().into_owned(),
            sha256: real_sha.clone(),
            size_bytes: real_size,
            width: 320,
            height: 240,
            duration: None,
        },
    );

    // 2. Directory at PathReference target -> NotAFile.
    let dir_target = tmp.path().join("dir_instead_of_file.mp4");
    fs::create_dir(&dir_target).expect("mkdir");
    project.media.insert(
        "media-2-dir".to_string(),
        SmartMedia {
            id: "media-2-dir".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: dir_target.to_string_lossy().into_owned(),
            sha256: real_sha.clone(),
            size_bytes: real_size,
            width: 320,
            height: 240,
            duration: None,
        },
    );

    // 3. Symlink inside `<project>/assets/` -> UnsafePath.
    let assets_dir = project_dir.join("assets");
    fs::create_dir_all(&assets_dir).expect("mkdir assets");
    symlink(&real_target, assets_dir.join("sneaky.mp4")).expect("symlink inside assets");
    project.media.insert(
        "media-3-asset-symlink".to_string(),
        SmartMedia {
            id: "media-3-asset-symlink".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/sneaky.mp4".to_string(),
            sha256: real_sha.clone(),
            size_bytes: real_size,
            width: 320,
            height: 240,
            duration: None,
        },
    );

    // 4. Missing copied asset inside `assets/` -> NotFound.
    project.media.insert(
        "media-4-missing-copied".to_string(),
        SmartMedia {
            id: "media-4-missing-copied".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/deleted.png".to_string(),
            sha256: real_sha,
            size_bytes: real_size,
            width: 64,
            height: 64,
            duration: None,
        },
    );

    let missing = inspect_missing_media(&project_dir, &project).expect("inspect");
    assert_eq!(missing.len(), 4);
    assert_eq!(missing[0].media_id, "media-1-symlink");
    assert_eq!(missing[0].reason, MissingMediaReason::UnsafePath);
    assert_eq!(missing[1].media_id, "media-2-dir");
    assert_eq!(missing[1].reason, MissingMediaReason::NotAFile);
    assert_eq!(missing[2].media_id, "media-3-asset-symlink");
    assert_eq!(missing[2].reason, MissingMediaReason::UnsafePath);
    assert_eq!(missing[3].media_id, "media-4-missing-copied");
    assert_eq!(missing[3].reason, MissingMediaReason::NotFound);
}

#[test]
fn probe_image_file_is_read_only_and_rejects_symlinks_truncated_and_corrupt_bytes() {
    let tmp = TempDir::new().expect("tempdir");
    let fixture_png = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png");
    let img_path = tmp.path().join("hero.png");
    fs::copy(&fixture_png, &img_path).expect("copy real png fixture");
    let expected_len = fs::metadata(&img_path).expect("fixture meta").len();

    let sha_before = sha256_file(&img_path).expect("sha before");
    let mtime_before = fs::metadata(&img_path)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let (w, h, size, sha) = probe_image_file(&img_path).expect("probe real png");
    assert!(w > 0 && h > 0);
    assert_eq!(size, expected_len);
    assert_eq!(sha, sha_before);
    assert_eq!(sha256_file(&img_path).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&img_path)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    // Header-only truncated PNG must be rejected by probe_image_file.
    let truncated_png = tmp.path().join("truncated.png");
    fs::write(&truncated_png, header_only_png(120, 80)).expect("write header-only png");
    assert!(
        probe_image_file(&truncated_png).is_err(),
        "truncated header-only PNG must be rejected"
    );

    let corrupt_path = tmp.path().join("corrupt.png");
    fs::write(&corrupt_path, b"not a valid image").expect("write corrupt");
    assert!(probe_image_file(&corrupt_path).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = tmp.path().join("link.png");
        symlink(&img_path, &link).expect("symlink");
        assert!(matches!(
            probe_image_file(&link),
            Err(zonda_doc::DocError::PathTraversal { .. })
        ));
    }
}
