//! Files that used to import and then fail to play, and files that import must not refuse.
//!
//! Fixtures, made with FFmpeg from the other `tests/fixtures/media_*` files:
//! - `media_far_start.mkv`: `media_quads.mp4` with `-output_ts_offset 20000000000`, and with the
//!   container duration patched to 1 s so that only the start time is out of range.
//! - `media_cover_only.m4a`: the attached picture of `media_cover.m4a` and nothing else.
//! - `media_wide_8k.mp4`: one 8192x4320 frame with 2:1 samples, red on the left, blue on the right.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{ASSETS_DIR_NAME, MediaKind, MediaStorage, SmartMedia, init_project_in_dir};
use zonda_media::{
    AsyncVideoDecoder, ImportOptions, MediaError, RelinkOptions, decode_frame_at, probe_video,
    relink_smart_media, smart_media_import,
};
use zonda_time::Ticks;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .join("tests/fixtures")
        .join(name)
}

fn new_project(tmp: &TempDir) -> PathBuf {
    init_project_in_dir(&tmp.path().join("proj"), "Imports", "2026-12-22T10:00:00Z")
        .expect("init project")
        .0
}

fn asset_count(project_dir: &Path) -> usize {
    fs::read_dir(project_dir.join(ASSETS_DIR_NAME)).map_or(0, Iterator::count)
}

#[test]
fn clip_whose_start_time_is_out_of_range_is_refused_before_it_is_imported() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    let clip = fixture("media_far_start.mkv");

    let results = [
        probe_video(&clip).map(drop),
        AsyncVideoDecoder::open(&clip, Box::new(|| {})).map(drop),
        smart_media_import(&project_dir, &clip, "far", ImportOptions::default()).map(drop),
    ];
    for result in results {
        assert!(matches!(result, Err(MediaError::Time(_))), "{result:?}");
    }
    assert_eq!(asset_count(&project_dir), 0);
}

#[test]
fn file_with_only_cover_art_is_refused_with_an_error_that_names_the_cause() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    let source = tmp.path().join("cover_only.m4a");
    fs::copy(fixture("media_cover_only.m4a"), &source).expect("copy fixture");
    let missing = SmartMedia {
        id: "song".to_string(),
        kind: MediaKind::Audio,
        storage: MediaStorage::PathReference,
        asset_path: "/nonexistent/cover_only.m4a".to_string(),
        sha256: "0".repeat(64),
        size_bytes: 1,
        width: 0,
        height: 0,
        duration: None,
    };

    let import = smart_media_import(&project_dir, &source, "song", ImportOptions::default())
        .expect_err("import");
    let relink = relink_smart_media(&project_dir, &missing, &source, RelinkOptions::default())
        .expect_err("relink");
    for error in [import.to_string(), relink.to_string()] {
        assert!(error.contains("no video or audio stream"), "{error}");
        assert!(error.contains("cover art"), "{error}");
    }
    assert_eq!(asset_count(&project_dir), 0);
}

#[test]
fn clip_stretched_past_the_size_limit_imports_and_shows_smaller() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    let clip = fixture("media_wide_8k.mp4");

    let media = smart_media_import(&project_dir, &clip, "wide", ImportOptions::default())
        .expect("import 8192x4320 with 2:1 samples");
    // 16384x4320, made smaller so that no side is longer than 8192.
    assert_eq!((media.width, media.height), (8192, 2160));

    let frame = decode_frame_at(&clip, Ticks::ZERO).expect("decode");
    assert_eq!((frame.width, frame.height), (media.width, media.height));
    let chroma_width = frame.width.div_ceil(2) as usize;
    let middle_row = frame.height as usize / 4 * chroma_width;
    let is_blue = |x: usize| frame.u_plane[middle_row + x] > frame.v_plane[middle_row + x];
    assert!(!is_blue(16) && !is_blue(chroma_width / 2 - 16));
    assert!(is_blue(chroma_width / 2 + 16) && is_blue(chroma_width - 16));
}
