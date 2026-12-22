//! Edge cases for fonts as Smart Media that the frozen import tests do not cover.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{MediaStorage, init_project_in_dir, probe_font_file, resolve_smart_media_path};
use zonda_media::{ImportOptions, RelinkOptions, relink_smart_media, smart_media_import};

fn font_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fonts")
        .join(name)
}

#[test]
fn relinking_a_font_from_outside_the_project_copies_it_into_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("relink"), "Relink", "2026-12-21T10:00:00Z")
            .expect("init project");
    let source = tmp.path().join("source.ttf");
    fs::copy(font_fixture("zonda-fixture-block.ttf"), &source).expect("copy fixture");
    let font = smart_media_import(
        &project_dir,
        &source,
        "media-font",
        ImportOptions::default(),
    )
    .expect("import font");
    fs::remove_file(resolve_smart_media_path(&project_dir, &font).expect("asset path"))
        .expect("lose the asset");

    let outside = tmp.path().join("replacement.ttf");
    fs::rename(&source, &outside).expect("move the source font");
    let report = relink_smart_media(
        &project_dir,
        &font,
        &outside,
        RelinkOptions {
            require_checksum_match: true,
        },
    )
    .expect("relink font");

    let relinked = &report.media;
    relinked.validate().expect("relinked record validates");
    assert_eq!(relinked.storage, MediaStorage::CopiedAsset);
    assert!(relinked.asset_path.starts_with("assets/"));
    fs::remove_file(&outside).expect("the Project must not need the outside file");
    let stored = resolve_smart_media_path(&project_dir, relinked).expect("relinked asset");
    assert_eq!(
        probe_font_file(&stored)
            .expect("probe stored font")
            .family_name,
        "Zonda Fixture Block"
    );
}
