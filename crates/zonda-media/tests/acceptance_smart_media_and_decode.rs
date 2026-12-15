use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, init_project_in_dir,
    resolve_smart_media_path, sha256_file,
};
use zonda_media::{
    AsyncVideoDecoder, ImportOptions, MediaError, decode_frame_at, probe_video, smart_media_import,
};
use zonda_time::{FrameRate, Ticks};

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

/// Builds a valid >25 MiB MP4 on disk by appending an ISO-BMFF `free` box to our H.264 fixture.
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

#[test]
fn smart_media_import_copy_for_small_video_and_ai_output_preserves_source_sha256_and_mtime() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj"), "Import Copy", "2026-12-15T10:00:00Z")
            .expect("init project");

    // 1. Small video (<= 25 MB) is copied into `<project>/assets/`.
    let small_src = tmp.path().join("small_clip.mp4");
    fs::copy(fixture_bt709_mp4(), &small_src).expect("copy fixture");
    let sha_before = sha256_file(&small_src).expect("sha before");
    let mtime_before = fs::metadata(&small_src)
        .expect("meta before")
        .modified()
        .expect("mtime before");

    let imported = smart_media_import(
        &project_dir,
        &small_src,
        "media-small",
        ImportOptions::default(),
    )
    .expect("import small video");

    assert_eq!(imported.kind, MediaKind::Video);
    assert_eq!(imported.storage, MediaStorage::CopiedAsset);
    assert!(imported.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(imported.width, 128);
    assert_eq!(imported.height, 96);
    assert_eq!(imported.sha256, sha_before);

    // Source must remain completely unmutated.
    assert_eq!(sha256_file(&small_src).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&small_src)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    let copied_file = resolve_smart_media_path(&project_dir, &imported).expect("resolve copied");
    assert!(copied_file.is_file());
    assert!(!fs::symlink_metadata(&copied_file).expect("lstat").file_type().is_symlink());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(
            fs::metadata(&small_src).expect("src meta").ino(),
            fs::metadata(&copied_file).expect("dst meta").ino(),
            "copied asset must not be a hardlink"
        );
    }

    // 2. Any AI-generated output (even > 25 MB) MUST be copied into `<project>/assets/`.
    let ai_large_src = tmp.path().join("ai_output_large.mp4");
    write_large_valid_mp4(&ai_large_src, MAX_COPY_IMPORT_BYTES + 4096);
    let ai_sha_before = sha256_file(&ai_large_src).expect("ai sha before");
    let ai_mtime_before = fs::metadata(&ai_large_src)
        .expect("ai meta before")
        .modified()
        .expect("ai mtime before");

    let ai_media = smart_media_import(
        &project_dir,
        &ai_large_src,
        "media-ai-large",
        ImportOptions {
            asset_file_name: None,
            is_ai_generated: true,
        },
    )
    .expect("import large AI output");
    assert_eq!(ai_media.storage, MediaStorage::CopiedAsset);
    assert!(ai_media.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
    assert_eq!(ai_media.sha256, ai_sha_before);
    assert_eq!(sha256_file(&ai_large_src).expect("ai sha after"), ai_sha_before);
    assert_eq!(
        fs::metadata(&ai_large_src)
            .expect("ai meta after")
            .modified()
            .expect("ai mtime after"),
        ai_mtime_before
    );
}

#[test]
fn smart_media_import_large_video_uses_reflink_or_path_reference_never_hardlink_or_symlink() {
    // Part A: Large (> 25 MB) video on /tmp (tmpfs on Linux / ext4 on CI -> non-reflink fallback).
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj-fallback"), "Fallback", "2026-12-15T10:00:00Z")
            .expect("init");
    let large_src = tmp.path().join("large_capture.mp4");
    write_large_valid_mp4(&large_src, MAX_COPY_IMPORT_BYTES + 4096);

    let sha_before = sha256_file(&large_src).expect("sha before");
    let mtime_before = fs::metadata(&large_src)
        .expect("meta before")
        .modified()
        .expect("mtime before");
    #[cfg(unix)]
    let nlink_before = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&large_src).expect("src meta").nlink()
    };

    let media = smart_media_import(
        &project_dir,
        &large_src,
        "media-large",
        ImportOptions::default(),
    )
    .expect("import large video");

    assert_eq!(media.kind, MediaKind::Video);
    assert!(
        matches!(
            media.storage,
            MediaStorage::ReflinkedAsset | MediaStorage::PathReference
        ),
        "large non-AI video must use ReflinkedAsset or PathReference, got {:?}",
        media.storage
    );
    assert_eq!(media.sha256, sha_before);
    assert!(media.size_bytes > MAX_COPY_IMPORT_BYTES);

    // Source file must never be mutated or hardlinked.
    assert_eq!(sha256_file(&large_src).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&large_src)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&large_src).expect("src meta after").nlink(),
            nlink_before,
            "Smart Media Import must NEVER create a hardlink to the source file"
        );
    }

    let resolved = resolve_smart_media_path(&project_dir, &media).expect("resolve imported");
    assert!(
        !fs::symlink_metadata(&resolved)
            .expect("lstat resolved")
            .file_type()
            .is_symlink(),
        "Smart Media Import must NEVER create a symlink"
    );

    match media.storage {
        MediaStorage::PathReference => {
            assert_eq!(resolved, fs::canonicalize(&large_src).expect("canonical src"));
            // No file should have been copied/linked into `<project>/assets/` on fallback.
            let assets_dir = project_dir.join(ASSETS_DIR_NAME);
            if assets_dir.exists() {
                let entries: Vec<_> = fs::read_dir(&assets_dir)
                    .expect("read assets")
                    .collect();
                assert!(
                    entries.is_empty(),
                    "PathReference fallback must not place files or links in assets/"
                );
            }
        }
        MediaStorage::ReflinkedAsset => {
            assert!(media.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/")));
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_ne!(
                    fs::metadata(&large_src).expect("src meta").ino(),
                    fs::metadata(&resolved).expect("dst meta").ino(),
                    "ReflinkedAsset must have its own distinct CoW inode, never a hardlink"
                );
            }
        }
        MediaStorage::CopiedAsset => unreachable!("checked above"),
    }

    // Part B: Explicitly test same-FS under target/ (Btrfs on local dev host -> tests real FICLONE!)
    // AND cross-device fallback (/tmp -> target/ if on separate devices).
    let target_tmp_root = repo_root().join("target").join("tmp-smart-media-test");
    fs::create_dir_all(&target_tmp_root).expect("mkdir target tmp");
    let local_tmp = TempDir::new_in(&target_tmp_root).expect("tempdir in target");

    let (same_fs_proj, _) = init_project_in_dir(
        &local_tmp.path().join("proj-same-fs"),
        "Same FS",
        "2026-12-15T10:00:00Z",
    )
    .expect("init same-fs proj");
    let same_fs_large = local_tmp.path().join("same_fs_large.mp4");
    write_large_valid_mp4(&same_fs_large, MAX_COPY_IMPORT_BYTES + 4096);
    let same_fs_media = smart_media_import(
        &same_fs_proj,
        &same_fs_large,
        "media-same-fs",
        ImportOptions::default(),
    )
    .expect("import same-fs large");
    assert!(matches!(
        same_fs_media.storage,
        MediaStorage::ReflinkedAsset | MediaStorage::PathReference
    ));
    let same_fs_resolved =
        resolve_smart_media_path(&same_fs_proj, &same_fs_media).expect("resolve same-fs");
    assert!(!fs::symlink_metadata(&same_fs_resolved)
        .expect("lstat")
        .file_type()
        .is_symlink());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&same_fs_large).expect("meta").nlink(), 1);
        if same_fs_media.storage == MediaStorage::ReflinkedAsset {
            assert_ne!(
                fs::metadata(&same_fs_large).expect("src").ino(),
                fs::metadata(&same_fs_resolved).expect("dst").ino()
            );
        }
        // Cross-device check: if /tmp and target/ are on different devices, importing /tmp file into target/ project MUST fall back to PathReference.
        let dev_tmp = fs::metadata(&large_src).expect("tmp dev").dev();
        let dev_target = fs::metadata(&same_fs_proj).expect("target dev").dev();
        if dev_tmp != dev_target {
            let cross = smart_media_import(
                &same_fs_proj,
                &large_src,
                "media-cross-dev",
                ImportOptions::default(),
            )
            .expect("cross-dev import");
            assert_eq!(
                cross.storage,
                MediaStorage::PathReference,
                "cross-device large import must fall back to PathReference"
            );
        }
    }
}

#[test]
fn async_decoder_triple_buffer_handoff_coalesced_seek_wakeup_and_swscale_fallback() {
    let mp4 = fixture_bt709_mp4();
    let probe = probe_video(&mp4).expect("probe h264 fixture");
    assert_eq!(probe.width, 128);
    assert_eq!(probe.height, 96);
    assert!(probe.is_yuv420p);
    assert_eq!(probe.frame_rate, FrameRate::FPS_30);

    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);
    let mut decoder = AsyncVideoDecoder::open(
        &mp4,
        Box::new(move || {
            wake_counter.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .expect("open async decoder");
    let handoff = decoder.handoff();

    let wait_for_frame = |last_seq: u64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(frame) = handoff.try_take_newer(last_seq) {
                return frame;
            }
            if let Some(err) = decoder.last_error() {
                panic!("decoder error: {err}");
            }
            assert!(Instant::now() < deadline, "timed out waiting for decoded frame");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // 1. Seek to t = 0 (frame 0).
    decoder.request_seek(Ticks::ZERO);
    let frame0 = wait_for_frame(0);
    assert_eq!(frame0.width, 128);
    assert_eq!(frame0.height, 96);
    assert!(wake_count.load(Ordering::SeqCst) >= 1, "wakeup callback must fire");

    // Repeated try_take_newer(uploaded_seq) returns None -> zero redundant GPU uploads!
    let seq0 = frame0.seq;
    assert!(handoff.try_take_newer(seq0).is_none());

    // Recycle frame0 back into the 3-buffer pool.
    let y0_top_left = frame0.y_plane[0];
    handoff.recycle(frame0);

    // 2. Coalesced seek burst: issue rapid seeks ending at frame 15 (t = 352_800_000 = 0.5s).
    let t_frame15 = FrameRate::FPS_30.frame_to_ticks(15).expect("frame 15");
    for f in [1, 3, 5, 8, 12, 15] {
        decoder.request_seek(FrameRate::FPS_30.frame_to_ticks(f).expect("tick"));
    }
    let frame15 = wait_for_frame(seq0);
    // Ensure we settle on frame 15 if an intermediate seek was already in-flight.
    let mut latest = frame15;
    if latest.pts != t_frame15 {
        let prev_seq = latest.seq;
        handoff.recycle(latest);
        latest = wait_for_frame(prev_seq);
    }
    assert_eq!(latest.pts, t_frame15);
    assert_ne!(
        latest.y_plane[0], y0_top_left,
        "frame 15 top-left luma (Yellow) must differ from frame 0 (Red)"
    );

    let seq15 = latest.seq;
    handoff.recycle(latest);

    // 3. Seek to frame 25 (t = 588_000_000).
    let t_frame25 = FrameRate::FPS_30.frame_to_ticks(25).expect("frame 25");
    decoder.request_seek(t_frame25);
    let frame25 = wait_for_frame(seq15);
    assert_eq!(frame25.pts, t_frame25);
    handoff.recycle(frame25);

    let stats = handoff.stats();
    assert!(stats.published_count >= 3);
    assert!(stats.recycled_count >= 1, "triple-buffer pool must recycle frames");
    assert!(stats.pool_len <= 3, "triple-buffer pool must stay bounded at <= 3 buffers");

    decoder.stop();

    // 4. Non-YUV420P stream (yuv444p) falls back automatically via swscale to planar YUV420P.
    let yuv444 = fixture_yuv444p_mp4();
    let probe_444 = probe_video(&yuv444).expect("probe yuv444p");
    assert!(!probe_444.is_yuv420p);
    let converted = decode_frame_at(&yuv444, Ticks::ZERO).expect("decode yuv444p via swscale");
    assert_eq!(converted.width, 64);
    assert_eq!(converted.height, 64);
    assert_eq!(converted.y_plane.len(), 64 * 64);
    assert_eq!(converted.u_plane.len(), 32 * 32);
    assert_eq!(converted.v_plane.len(), 32 * 32);
}

#[test]
fn adversarial_corrupt_truncated_and_missing_media_fail_with_structured_errors() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Missing file.
    let missing = tmp.path().join("does_not_exist.mp4");
    assert!(matches!(
        probe_video(&missing),
        Err(MediaError::OpenFailed { .. } | MediaError::Io { .. })
    ));
    assert!(decode_frame_at(&missing, Ticks::ZERO).is_err());

    // 2. Empty file.
    let empty = tmp.path().join("empty.mp4");
    fs::write(&empty, b"").expect("write empty");
    assert!(probe_video(&empty).is_err());
    assert!(decode_frame_at(&empty, Ticks::ZERO).is_err());

    // 3. Random garbage bytes.
    let garbage = tmp.path().join("garbage.mp4");
    fs::write(&garbage, b"not a valid media container at all 1234567890").expect("write garbage");
    assert!(probe_video(&garbage).is_err());
    assert!(decode_frame_at(&garbage, Ticks::ZERO).is_err());

    // 4. Truncated real MP4 (first 128 bytes only).
    let real_bytes = fs::read(fixture_bt709_mp4()).expect("read real mp4");
    let truncated = tmp.path().join("truncated.mp4");
    fs::write(&truncated, &real_bytes[..128.min(real_bytes.len())]).expect("write truncated");
    assert!(probe_video(&truncated).is_err());
    assert!(decode_frame_at(&truncated, Ticks::ZERO).is_err());

    // 5. Smart Media Import rejects corrupt video without leaving files in `<project>/assets/`.
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj-bad"), "Bad Media", "2026-12-15T10:00:00Z")
            .expect("init");
    assert!(
        smart_media_import(&project_dir, &truncated, "media-bad", ImportOptions::default())
            .is_err()
    );
    let assets_dir = project_dir.join(ASSETS_DIR_NAME);
    if assets_dir.exists() {
        assert_eq!(fs::read_dir(&assets_dir).expect("read assets").count(), 0);
    }
}
