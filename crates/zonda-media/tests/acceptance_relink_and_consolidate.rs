use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, SmartMedia,
    init_project_in_dir, inspect_missing_media, resolve_smart_media_path, save_project_dir,
    sha256_file,
};
use zonda_media::{
    ImportOptions, MediaError, RelinkMatchKind, RelinkOptions, consolidate_project_media,
    decode_frame_at, relink_missing_media_from_dir, relink_smart_media, smart_media_import,
};
use zonda_time::Ticks;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-media sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn fixture_yuv444p_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_yuv444p_clip.mp4")
}

fn fixture_sample_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

/// Writes a valid 48 kHz mono 16-bit PCM WAV file (0.1 s silence) for read-only audio probing.
fn write_valid_pcm16_wav(dst: &Path) {
    let sample_rate: u32 = 48_000;
    let num_samples: u32 = 4_800;
    let data_bytes: u32 = num_samples * 2;
    let riff_size: u32 = 36 + data_bytes;
    let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.resize((44 + data_bytes) as usize, 0);
    fs::write(dst, &wav).expect("write pcm16 wav");
}

/// Appends a valid ISO-BMFF `free` box to build a valid >25 MiB MP4 on disk.
fn write_large_valid_mp4(dst: &Path, base_fixture: &Path, target_min_bytes: u64) {
    let base = fs::read(base_fixture).expect("read fixture mp4");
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

#[test]
fn relink_direct_and_search_dir_preserves_source_sha256_and_mtime_and_restores_decode() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-relink"),
        "Relink Flow",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    let orig_dir = tmp.path().join("drive-old");
    let new_dir = tmp.path().join("drive-new").join("nested");
    fs::create_dir_all(&orig_dir).expect("mkdir old");
    fs::create_dir_all(&new_dir).expect("mkdir new");

    let src_video = orig_dir.join("hero_take1.mp4");
    write_large_valid_mp4(&src_video, &fixture_bt709_mp4(), MAX_COPY_IMPORT_BYTES + 4096);
    let sha_orig = sha256_file(&src_video).expect("sha orig");
    let mtime_orig = fs::metadata(&src_video)
        .expect("meta orig")
        .modified()
        .expect("mtime orig");

    // Force a PathReference record (simulating non-reflink or cross-device import).
    let canonical_src = fs::canonicalize(&src_video).expect("canonical src");
    let media = SmartMedia {
        id: "media-hero".to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::PathReference,
        asset_path: canonical_src.to_string_lossy().into_owned(),
        sha256: sha_orig.clone(),
        size_bytes: fs::metadata(&canonical_src).expect("meta").len(),
        width: 128,
        height: 96,
        duration: None,
    };
    project.media.insert(media.id.clone(), media.clone());
    save_project_dir(&project_dir, &project).expect("save");

    // Move AND rename the file to `drive-new/nested/renamed_hero.mp4`.
    let moved_video = new_dir.join("renamed_hero.mp4");
    fs::rename(&src_video, &moved_video).expect("move video");
    let mtime_moved = fs::metadata(&moved_video)
        .expect("meta moved")
        .modified()
        .expect("mtime moved");

    // 1. Project reports missing media with zero panics.
    let missing = inspect_missing_media(&project_dir, &project).expect("inspect missing");
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].media_id, "media-hero");

    // 2. Search-directory relink locates the renamed file by exact SHA-256!
    let search_outcomes = relink_missing_media_from_dir(
        &project_dir,
        &project,
        &tmp.path().join("drive-new"),
        None,
        RelinkOptions {
            require_checksum_match: true,
        },
    )
    .expect("search relink by sha256");
    assert_eq!(search_outcomes.len(), 1);
    assert_eq!(search_outcomes[0].match_kind, RelinkMatchKind::SearchSha256);
    assert!(search_outcomes[0].checksum_matched);
    assert_eq!(search_outcomes[0].media.sha256, sha_orig);
    assert_eq!(search_outcomes[0].media.width, 128);
    assert_eq!(search_outcomes[0].media.height, 96);
    assert!(search_outcomes[0].media.duration.is_some());

    // Source SHA-256 and mtime must remain untouched after relink!
    assert_eq!(sha256_file(&moved_video).expect("sha after"), sha_orig);
    assert_eq!(
        fs::metadata(&moved_video)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_moved
    );
    assert_eq!(mtime_moved, mtime_orig);

    // 3. Apply relinked record, confirm missing status clears and frame decode succeeds.
    project.media.insert(
        search_outcomes[0].media.id.clone(),
        search_outcomes[0].media.clone(),
    );
    assert!(
        inspect_missing_media(&project_dir, &project)
            .expect("inspect after")
            .is_empty()
    );
    let resolved =
        resolve_smart_media_path(&project_dir, &search_outcomes[0].media).expect("resolve");
    let frame = decode_frame_at(&resolved, Ticks::ZERO).expect("decode relinked frame");
    assert_eq!((frame.width, frame.height), (128, 96));

    // 4. Direct relink to a replacement video (different content, same MediaKind):
    let replacement = tmp.path().join("replacement.mp4");
    fs::copy(fixture_yuv444p_mp4(), &replacement).expect("copy replacement");
    let err_strict = relink_smart_media(
        &project_dir,
        &media,
        &replacement,
        RelinkOptions {
            require_checksum_match: true,
        },
    )
    .expect_err("strict checksum mode must reject different content");
    assert!(matches!(err_strict, MediaError::ChecksumMismatch { .. }));

    let replaced = relink_smart_media(
        &project_dir,
        &media,
        &replacement,
        RelinkOptions {
            require_checksum_match: false,
        },
    )
    .expect("direct relink with different content succeeds when strict=false");
    assert_eq!(replaced.match_kind, RelinkMatchKind::ExplicitPath);
    assert!(!replaced.checksum_matched);
    assert_eq!(replaced.media.sha256, sha256_file(&replacement).expect("sha"));

    // 5. Search-directory filename fallback when checksum differs and strict=false:
    let fallback_dir = tmp.path().join("fallback-search");
    fs::create_dir_all(&fallback_dir).expect("mkdir fallback");
    let same_name = fallback_dir.join("hero_take1.mp4");
    fs::copy(fixture_yuv444p_mp4(), &same_name).expect("copy same name");
    let mut proj_for_filename = project.clone();
    proj_for_filename.media.insert(media.id.clone(), media);
    let fname_outcomes = relink_missing_media_from_dir(
        &project_dir,
        &proj_for_filename,
        &fallback_dir,
        Some("media-hero"),
        RelinkOptions {
            require_checksum_match: false,
        },
    )
    .expect("filename fallback relink");
    assert_eq!(fname_outcomes.len(), 1);
    assert_eq!(fname_outcomes[0].match_kind, RelinkMatchKind::SearchFilename);
    assert!(!fname_outcomes[0].checksum_matched);
}

#[test]
fn relink_rejects_traversal_symlinks_corrupt_media_and_kind_mismatch() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("proj-sec"),
        "Relink Security",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    let valid_video = tmp.path().join("valid.mp4");
    fs::copy(fixture_bt709_mp4(), &valid_video).expect("copy video");
    let canonical_tmp = fs::canonicalize(tmp.path()).expect("canonicalize tmp");
    let missing_orig = canonical_tmp.join("nonexistent").join("orig.mp4");
    let existing = SmartMedia {
        id: "media-v".to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::PathReference,
        asset_path: missing_orig.to_string_lossy().into_owned(),
        sha256: sha256_file(&valid_video).expect("sha"),
        size_bytes: fs::metadata(&valid_video).expect("meta").len(),
        width: 128,
        height: 96,
        duration: None,
    };

    // 1. Path traversal `..` rejected.
    let traversal = tmp.path().join("sub").join("..").join("valid.mp4");
    let err = relink_smart_media(&project_dir, &existing, &traversal, RelinkOptions::default())
        .expect_err("traversal must fail");
    assert!(matches!(err, MediaError::Doc(DocError::PathTraversal { .. })));

    // 2. Corrupt non-media file rejected.
    let corrupt = tmp.path().join("not_media.mp4");
    fs::write(&corrupt, b"totally corrupt bytes").expect("write corrupt");
    assert!(
        relink_smart_media(&project_dir, &existing, &corrupt, RelinkOptions::default()).is_err()
    );

    // 3. Kind mismatch (Video -> Audio and Video -> Image) rejected.
    let audio_candidate = tmp.path().join("tone.wav");
    write_valid_pcm16_wav(&audio_candidate);
    let err_kind = relink_smart_media(
        &project_dir,
        &existing,
        &audio_candidate,
        RelinkOptions::default(),
    )
    .expect_err("video->audio kind mismatch must fail");
    assert!(matches!(
        err_kind,
        MediaError::KindMismatch {
            expected: MediaKind::Video,
            found: MediaKind::Audio,
            ..
        }
    ));

    let img_candidate = tmp.path().join("still.png");
    fs::copy(fixture_sample_png(), &img_candidate).expect("copy png");
    let err_img_kind = relink_smart_media(
        &project_dir,
        &existing,
        &img_candidate,
        RelinkOptions::default(),
    )
    .expect_err("video->image kind mismatch must fail");
    assert!(matches!(
        err_img_kind,
        MediaError::KindMismatch {
            expected: MediaKind::Video,
            found: MediaKind::Image,
            ..
        }
    ));

    // 4. Direct symlink candidate rejected, and search_dir ignores symlinks.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym = tmp.path().join("sym.mp4");
        symlink(&valid_video, &sym).expect("symlink");
        let err_sym = relink_smart_media(&project_dir, &existing, &sym, RelinkOptions::default())
            .expect_err("symlink candidate must fail");
        assert!(matches!(
            err_sym,
            MediaError::Doc(DocError::PathTraversal { .. })
        ));

        let sym_search = tmp.path().join("sym-only-search");
        fs::create_dir(&sym_search).expect("mkdir");
        symlink(&valid_video, sym_search.join("orig.mp4")).expect("symlink inside search");
        let mut proj = zonda_doc::Project::new("Sym Search", "2026-12-15T10:00:00Z").expect("proj");
        proj.media.insert(existing.id.clone(), existing);
        let err_not_found = relink_missing_media_from_dir(
            &project_dir,
            &proj,
            &sym_search,
            Some("media-v"),
            RelinkOptions::default(),
        )
        .expect_err("search_dir must skip symlinks");
        assert!(matches!(
            err_not_found,
            MediaError::RelinkCandidateNotFound { .. }
        ));
    }
}

#[test]
fn consolidate_materializes_external_assets_without_hardlinks_symlinks_or_source_mutation() {
    // Part A: Large (>25 MB) video + small (<=25 MB) PathReference on `/tmp` (copy fallback)
    // plus same-FS test under `target/` (real FICLONE on Btrfs / copy fallback on ext4).
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-consolidate"),
        "Consolidate Project",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    // 1. Small external PathReference (<= 25 MB) -> must become CopiedAsset.
    let small_ext = tmp.path().join("ext_small.mp4");
    fs::copy(fixture_bt709_mp4(), &small_ext).expect("copy small");
    let small_canon = fs::canonicalize(&small_ext).expect("canon small");
    let small_sha = sha256_file(&small_canon).expect("sha small");
    let small_mtime = fs::metadata(&small_canon)
        .expect("meta small")
        .modified()
        .expect("mtime small");
    project.media.insert(
        "media-small-ref".to_string(),
        SmartMedia {
            id: "media-small-ref".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: small_canon.to_string_lossy().into_owned(),
            sha256: small_sha.clone(),
            size_bytes: fs::metadata(&small_canon).expect("meta").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );

    // 2. Large (> 25 MB) external PathReference -> must become ReflinkedAsset or CopiedAsset.
    let large_ext = tmp.path().join("ext_large.mp4");
    write_large_valid_mp4(&large_ext, &fixture_bt709_mp4(), MAX_COPY_IMPORT_BYTES + 4096);
    let large_canon = fs::canonicalize(&large_ext).expect("canon large");
    let large_sha = sha256_file(&large_canon).expect("sha large");
    let large_mtime = fs::metadata(&large_canon)
        .expect("meta large")
        .modified()
        .expect("mtime large");
    #[cfg(unix)]
    let large_nlink_before = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&large_canon).expect("meta").nlink()
    };
    project.media.insert(
        "media-large-ref".to_string(),
        SmartMedia {
            id: "media-large-ref".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: large_canon.to_string_lossy().into_owned(),
            sha256: large_sha.clone(),
            size_bytes: fs::metadata(&large_canon).expect("meta").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );

    // 3. Already-copied asset -> counted as already_local_count, untouched.
    let local_src = tmp.path().join("already_local.mp4");
    fs::copy(fixture_yuv444p_mp4(), &local_src).expect("copy local");
    let imported_local = smart_media_import(
        &project_dir,
        &local_src,
        "media-already-local",
        ImportOptions::default(),
    )
    .expect("import local");
    project
        .media
        .insert(imported_local.id.clone(), imported_local);

    let report = consolidate_project_media(&project_dir, &project, &[]).expect("consolidate");
    assert_eq!(report.already_local_count, 1);
    assert_eq!(report.consolidated.len(), 2);

    // Original source files MUST keep identical SHA-256, mtime, and nlink (zero hardlinks!).
    assert_eq!(sha256_file(&small_canon).expect("small sha after"), small_sha);
    assert_eq!(
        fs::metadata(&small_canon)
            .expect("small meta after")
            .modified()
            .expect("small mtime after"),
        small_mtime
    );
    assert_eq!(sha256_file(&large_canon).expect("large sha after"), large_sha);
    assert_eq!(
        fs::metadata(&large_canon)
            .expect("large meta after")
            .modified()
            .expect("large mtime after"),
        large_mtime
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&large_canon).expect("large meta").nlink(),
            large_nlink_before,
            "Consolidate must NEVER create a hardlink"
        );
    }

    for entry in &report.consolidated {
        assert!(entry.new_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
        assert!(matches!(
            entry.storage,
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
        ));
        let stored_on_disk = project_dir.join(&entry.media.asset_path);
        assert!(
            !fs::symlink_metadata(&stored_on_disk)
                .expect("lstat stored asset path")
                .file_type()
                .is_symlink(),
            "Consolidate must NEVER create a symlink"
        );
        let dst = resolve_smart_media_path(&project_dir, &entry.media).expect("resolve dst");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let src_path = Path::new(&entry.previous_path);
            assert_ne!(
                fs::metadata(src_path).expect("src meta").ino(),
                fs::metadata(&stored_on_disk).expect("dst meta").ino(),
                "Consolidated asset must have a distinct inode (never a hardlink)"
            );
            assert_eq!(
                fs::metadata(&stored_on_disk).expect("dst nlink").nlink(),
                1,
                "Published asset must have link count 1"
            );
        }
        let _ = dst;
        project.media.insert(entry.media.id.clone(), entry.media.clone());
    }

    // Delete BOTH original external source files -> consolidated project remains fully decodable!
    fs::remove_file(&small_canon).expect("remove small external");
    fs::remove_file(&large_canon).expect("remove large external");

    assert!(
        inspect_missing_media(&project_dir, &project)
            .expect("inspect after deleting originals")
            .is_empty()
    );
    let large_consolidated = project.media.get("media-large-ref").expect("large record");
    let resolved_large =
        resolve_smart_media_path(&project_dir, large_consolidated).expect("resolve consolidated");
    let decoded = decode_frame_at(&resolved_large, Ticks::ZERO).expect("decode after delete");
    assert_eq!((decoded.width, decoded.height), (128, 96));

    // Part B: Same-FS >25 MB consolidation under `target/` (exercises real FICLONE on Btrfs!).
    let target_tmp_root = repo_root().join("target").join("tmp-consolidate-test");
    fs::create_dir_all(&target_tmp_root).expect("mkdir target tmp");
    let local_tmp = TempDir::new_in(&target_tmp_root).expect("tempdir in target");
    let (local_proj_dir, mut local_proj) = init_project_in_dir(
        &local_tmp.path().join("proj-same-fs"),
        "Same FS Consolidate",
        "2026-12-15T10:00:00Z",
    )
    .expect("init same-fs proj");
    let same_fs_large = local_tmp.path().join("same_fs_large.mp4");
    write_large_valid_mp4(
        &same_fs_large,
        &fixture_bt709_mp4(),
        MAX_COPY_IMPORT_BYTES + 4096,
    );
    let same_fs_canon = fs::canonicalize(&same_fs_large).expect("canon");
    let same_fs_sha = sha256_file(&same_fs_canon).expect("sha");
    local_proj.media.insert(
        "media-same-fs".to_string(),
        SmartMedia {
            id: "media-same-fs".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: same_fs_canon.to_string_lossy().into_owned(),
            sha256: same_fs_sha.clone(),
            size_bytes: fs::metadata(&same_fs_canon).expect("meta").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );
    let same_fs_report =
        consolidate_project_media(&local_proj_dir, &local_proj, &[]).expect("consolidate same-fs");
    assert_eq!(same_fs_report.consolidated.len(), 1);
    assert!(matches!(
        same_fs_report.consolidated[0].storage,
        MediaStorage::ReflinkedAsset | MediaStorage::CopiedAsset
    ));
    let stored_same_fs = local_proj_dir.join(&same_fs_report.consolidated[0].media.asset_path);
    assert!(
        !fs::symlink_metadata(&stored_same_fs)
            .expect("lstat stored same-fs")
            .file_type()
            .is_symlink()
    );
    let dst_same_fs =
        resolve_smart_media_path(&local_proj_dir, &same_fs_report.consolidated[0].media)
            .expect("resolve same-fs dst");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(
            fs::metadata(&same_fs_canon).expect("src").ino(),
            fs::metadata(&stored_same_fs).expect("dst").ino(),
            "same-FS consolidate must never create a hardlink"
        );
    }
    fs::remove_file(&same_fs_canon).expect("delete original same-fs");
    assert_eq!(sha256_file(&dst_same_fs).expect("dst sha"), same_fs_sha);
    let frame_same_fs = decode_frame_at(&dst_same_fs, Ticks::ZERO).expect("decode same-fs");
    assert_eq!((frame_same_fs.width, frame_same_fs.height), (128, 96));
}

#[test]
fn consolidate_prevalidates_missing_sources_and_disambiguates_name_collisions() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-consolidate-edge"),
        "Consolidate Edge",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    // 1. One healthy + one missing PathReference -> fails BEFORE writing anything into `assets/`.
    let ok_src = tmp.path().join("dir-a").join("clip.mp4");
    fs::create_dir_all(ok_src.parent().expect("parent")).expect("mkdir a");
    fs::copy(fixture_bt709_mp4(), &ok_src).expect("copy a");
    let ok_canon = fs::canonicalize(&ok_src).expect("canon a");
    project.media.insert(
        "media-a".to_string(),
        SmartMedia {
            id: "media-a".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: ok_canon.to_string_lossy().into_owned(),
            sha256: sha256_file(&ok_canon).expect("sha a"),
            size_bytes: fs::metadata(&ok_canon).expect("meta a").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );
    project.media.insert(
        "media-missing".to_string(),
        SmartMedia {
            id: "media-missing".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: tmp
                .path()
                .join("vanished.mp4")
                .to_string_lossy()
                .into_owned(),
            sha256: sha256_file(&ok_canon).expect("sha"),
            size_bytes: 1234,
            width: 128,
            height: 96,
            duration: None,
        },
    );

    let err = consolidate_project_media(&project_dir, &project, &[])
        .expect_err("must fail when any target is missing");
    assert!(matches!(err, MediaError::MissingSource { .. }));
    assert!(
        !project_dir.join(ASSETS_DIR_NAME).exists(),
        "pre-validation must prevent writing partial files into assets/"
    );

    // 2. Replace missing asset with a distinct file sharing the exact basename `clip.mp4` -> disambiguates cleanly!
    let b_src = tmp.path().join("dir-b").join("clip.mp4");
    fs::create_dir_all(b_src.parent().expect("parent")).expect("mkdir b");
    fs::copy(fixture_yuv444p_mp4(), &b_src).expect("copy b");
    let b_canon = fs::canonicalize(&b_src).expect("canon b");
    project.media.remove("media-missing");
    project.media.insert(
        "media-b".to_string(),
        SmartMedia {
            id: "media-b".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: b_canon.to_string_lossy().into_owned(),
            sha256: sha256_file(&b_canon).expect("sha b"),
            size_bytes: fs::metadata(&b_canon).expect("meta b").len(),
            width: 64,
            height: 64,
            duration: None,
        },
    );

    let report = consolidate_project_media(&project_dir, &project, &[]).expect("consolidate both");
    assert_eq!(report.consolidated.len(), 2);
    assert_ne!(
        report.consolidated[0].new_path,
        report.consolidated[1].new_path,
        "distinct content with same basename must disambiguate cleanly"
    );
    assert_eq!(
        sha256_file(&project_dir.join(&report.consolidated[0].new_path)).expect("sha 0"),
        sha256_file(&ok_canon).expect("orig 0")
    );
    assert_eq!(
        sha256_file(&project_dir.join(&report.consolidated[1].new_path)).expect("sha 1"),
        sha256_file(&b_canon).expect("orig 1")
    );
}

#[test]
fn consolidate_rejects_modified_path_reference_source_with_checksum_mismatch_before_writing_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-consolidate-checksum"),
        "Consolidate Checksum Guard",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    // 1. Healthy unmodified PathReference asset.
    let healthy_src = tmp.path().join("healthy.mp4");
    fs::copy(fixture_bt709_mp4(), &healthy_src).expect("copy healthy");
    let healthy_canon = fs::canonicalize(&healthy_src).expect("canon healthy");
    project.media.insert(
        "media-1-healthy".to_string(),
        SmartMedia {
            id: "media-1-healthy".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: healthy_canon.to_string_lossy().into_owned(),
            sha256: sha256_file(&healthy_canon).expect("sha healthy"),
            size_bytes: fs::metadata(&healthy_canon).expect("meta healthy").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );

    // 2. Second PathReference whose backing file is overwritten in-place after import.
    let modified_src = tmp.path().join("edited_in_place.mp4");
    fs::copy(fixture_bt709_mp4(), &modified_src).expect("copy original");
    let modified_canon = fs::canonicalize(&modified_src).expect("canon modified");
    let original_sha = sha256_file(&modified_canon).expect("orig sha");
    project.media.insert(
        "media-2-modified".to_string(),
        SmartMedia {
            id: "media-2-modified".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: modified_canon.to_string_lossy().into_owned(),
            sha256: original_sha.clone(),
            size_bytes: fs::metadata(&modified_canon).expect("meta").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );

    // Overwrite the external file with different content (e.g., re-exported shorter clip).
    fs::copy(fixture_yuv444p_mp4(), &modified_canon).expect("overwrite external source");
    let mutated_sha = sha256_file(&modified_canon).expect("mutated sha");
    assert_ne!(original_sha, mutated_sha);

    let err = consolidate_project_media(&project_dir, &project, &[])
        .expect_err("modified PathReference source must be rejected before writing assets");
    assert!(
        matches!(
            err,
            MediaError::ChecksumMismatch {
                ref media_id,
                ref expected,
                ref actual,
            } if media_id == "media-2-modified"
                && expected == &original_sha
                && actual == &mutated_sha
        ),
        "expected ChecksumMismatch for media-2-modified, got {err:?}"
    );
    assert!(
        !project_dir.join(ASSETS_DIR_NAME).exists(),
        "pre-validation checksum failure must not write partial files into assets/"
    );
}

#[cfg(unix)]
#[test]
fn relink_skips_non_utf8_in_search_dir_and_rejects_non_utf8_explicit_candidate_without_panicking() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-utf8"),
        "Non UTF8 Relink",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    let canonical_tmp = fs::canonicalize(tmp.path()).expect("canon tmp");
    let search_dir = canonical_tmp.join("search");
    fs::create_dir_all(&search_dir).expect("mkdir search");

    // Write a valid MP4 under a non-UTF-8 filename AND a valid UTF-8 filename with identical bytes.
    let bad_name = OsStr::from_bytes(b"clip_\xff\xfe.mp4");
    let bad_path = search_dir.join(bad_name);
    fs::copy(fixture_bt709_mp4(), &bad_path).expect("copy non-utf8 mp4");
    let sha = sha256_file(&bad_path).expect("sha");
    let size = fs::metadata(&bad_path).expect("meta").len();

    let missing_orig = canonical_tmp.join("gone").join("clip.mp4");
    let media = SmartMedia {
        id: "media-utf8".to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::PathReference,
        asset_path: missing_orig.to_string_lossy().into_owned(),
        sha256: sha,
        size_bytes: size,
        width: 128,
        height: 96,
        duration: None,
    };
    project.media.insert(media.id.clone(), media.clone());

    // 1. Explicit relink to non-UTF-8 path returns structured DocError::InvalidField (no FFmpeg panic!).
    let err = relink_smart_media(&project_dir, &media, &bad_path, RelinkOptions::default())
        .expect_err("non-UTF-8 explicit candidate must fail cleanly");
    assert!(matches!(err, MediaError::Doc(DocError::InvalidField { .. })));

    // 2. Directory scan skips non-UTF-8 candidate and finds the valid UTF-8 sibling cleanly!
    let good_path = search_dir.join("z_valid_utf8.mp4");
    fs::copy(fixture_bt709_mp4(), &good_path).expect("copy valid utf8 mp4");
    let outcomes = relink_missing_media_from_dir(
        &project_dir,
        &project,
        &search_dir,
        Some("media-utf8"),
        RelinkOptions {
            require_checksum_match: true,
        },
    )
    .expect("search must skip non-utf8 and find valid utf8 match");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].new_path, good_path.to_string_lossy());
}

#[test]
fn consolidate_and_relink_enforce_batch_limit_before_disk_io_and_rollback_preserves_saved_assets() {
    use zonda_media::MAX_BULK_MEDIA_BATCH;

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("proj-batch"),
        "Batch Limit",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");
    let canonical_tmp = fs::canonicalize(tmp.path()).expect("canon tmp");
    let fake_sha = zonda_doc::sha256_bytes(b"placeholder");
    for idx in 0..=MAX_BULK_MEDIA_BATCH {
        let id = format!("media-{idx:04}");
        let path = canonical_tmp.join(format!("missing_{idx:04}.mp4"));
        project.media.insert(
            id.clone(),
            SmartMedia {
                id,
                kind: MediaKind::Video,
                storage: MediaStorage::PathReference,
                asset_path: path.to_string_lossy().into_owned(),
                sha256: fake_sha.clone(),
                size_bytes: 1024,
                width: 128,
                height: 96,
                duration: None,
            },
        );
    }

    let cons_err = consolidate_project_media(&project_dir, &project, &[])
        .expect_err("exceeding batch limit must fail before disk I/O");
    assert!(matches!(
        cons_err,
        MediaError::BatchLimitExceeded {
            actual,
            max
        } if actual == MAX_BULK_MEDIA_BATCH + 1 && max == MAX_BULK_MEDIA_BATCH
    ));
    assert!(!project_dir.join(ASSETS_DIR_NAME).exists());

    let relink_err = relink_missing_media_from_dir(
        &project_dir,
        &project,
        &canonical_tmp,
        None,
        RelinkOptions::default(),
    )
    .expect_err("relink exceeding batch limit must fail upfront");
    assert!(matches!(relink_err, MediaError::BatchLimitExceeded { .. }));

    // Verify rollback_created_files preserves files still referenced by persisted zonda.json.
    let (p2_dir, mut p2) = init_project_in_dir(
        &tmp.path().join("proj-rollback"),
        "Rollback Guard",
        "2026-12-15T10:00:00Z",
    )
    .expect("init p2");
    let src = tmp.path().join("src.mp4");
    fs::copy(fixture_bt709_mp4(), &src).expect("copy src");
    let src_canon = fs::canonicalize(&src).expect("canon src");
    p2.media.insert(
        "media-keep".to_string(),
        SmartMedia {
            id: "media-keep".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: src_canon.to_string_lossy().into_owned(),
            sha256: sha256_file(&src_canon).expect("sha"),
            size_bytes: fs::metadata(&src_canon).expect("meta").len(),
            width: 128,
            height: 96,
            duration: None,
        },
    );
    save_project_dir(&p2_dir, &p2).expect("save initial p2");

    let report = consolidate_project_media(&p2_dir, &p2, &[]).expect("consolidate p2");
    assert_eq!(report.created_asset_files.len(), 1);
    let created_file = report.created_asset_files[0].clone();
    assert!(created_file.is_file());

    // Simulate zonda.json already saved with the new asset path -> rollback must NOT delete it!
    p2.media.insert(
        "media-keep".to_string(),
        report.consolidated[0].media.clone(),
    );
    save_project_dir(&p2_dir, &p2).expect("save updated p2");
    report.rollback_created_files(&p2_dir);
    assert!(
        created_file.is_file(),
        "rollback must preserve created files still referenced by persisted zonda.json"
    );
}
