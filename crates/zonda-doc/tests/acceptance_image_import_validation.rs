//! Ticket #180: `import_image_copy` refuses incomplete images and symlinked sources before it
//! writes anything to the Project folder.
//!
//! `tests/fixtures/image_quad.{jpg,gif,bmp,webp}` (16x6) were made with FFmpeg n9.0.2:
//!
//! ```sh
//! ffmpeg -y -filter_complex "color=red:s=8x6:d=0.1[a];color=lime:s=8x6:d=0.1[b];[a][b]hstack" -frames:v 1 -update 1 -flags +bitexact -fflags +bitexact -map_metadata -1 image_quad.<ext>
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, MediaKind, import_image_copy, init_project_in_dir, sha256_bytes,
};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-doc sits two levels below repo root")
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(path).expect("read fixture")
}

fn new_project(tmp: &TempDir) -> PathBuf {
    init_project_in_dir(&tmp.path().join("proj"), "Images", "2026-12-22T10:00:00Z")
        .expect("init project")
        .0
}

fn assert_no_assets(project_dir: &Path, label: &str) {
    match fs::read_dir(project_dir.join(ASSETS_DIR_NAME)) {
        Ok(entries) => assert_eq!(entries.count(), 0, "{label}: residue in assets/"),
        Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{label}: {err}"),
    }
}

/// Writes `bytes` to `name` and expects the import to be refused without a trace.
fn assert_refused(tmp: &TempDir, project_dir: &Path, name: &str, bytes: &[u8], label: &str) {
    let source = tmp.path().join(name);
    fs::write(&source, bytes).expect("write source");
    for asset_name in [None, Some("renamed.png")] {
        let result = import_image_copy(project_dir, &source, "media-bad", asset_name);
        assert!(
            matches!(result, Err(DocError::InvalidImage { .. })),
            "{label}: expected InvalidImage, got {result:?}"
        );
        assert_no_assets(project_dir, label);
    }
    assert_eq!(
        fs::read(&source).expect("read source"),
        bytes,
        "{label}: source changed"
    );
}

#[test]
fn complete_images_of_every_supported_format_import() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    for ext in ["jpg", "gif", "bmp", "webp"] {
        let name = format!("image_quad.{ext}");
        let bytes = fixture_bytes(&name);
        let source = tmp.path().join(&name);
        fs::write(&source, &bytes).expect("write source");
        let media = import_image_copy(&project_dir, &source, &format!("media-{ext}"), None)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        assert_eq!(media.kind, MediaKind::Image);
        assert_eq!((media.width, media.height), (16, 6), "{name}: size");
        assert_eq!(media.sha256, sha256_bytes(&bytes), "{name}: checksum");
        assert_eq!(
            fs::read(project_dir.join(&media.asset_path)).expect("read copy"),
            bytes,
            "{name}: copy"
        );
    }
}

#[test]
fn adversarial_truncated_images_are_refused_before_anything_is_written() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);

    // Every possible cut of a PNG, including the one right after its header.
    let png = fixture_bytes("a2_sample_quad.png");
    for len in 1..png.len() {
        let label = format!("PNG cut to {len} of {} bytes", png.len());
        assert_refused(&tmp, &project_dir, "cut.png", &png[..len], &label);
    }

    for (name, len) in [
        ("image_quad.jpg", None),
        ("image_quad.webp", None),
        ("image_quad.gif", Some(13)), // The header that holds the size.
        ("image_quad.bmp", Some(54)), // Both headers and no pixels.
    ] {
        let bytes = fixture_bytes(name);
        let len = len.unwrap_or(bytes.len() / 2);
        let label = format!("{name} cut to {len} of {} bytes", bytes.len());
        assert_refused(&tmp, &project_dir, name, &bytes[..len], &label);
    }
}

#[test]
fn adversarial_png_without_pixel_data_or_with_oversized_chunks_is_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    let png = fixture_bytes("a2_sample_quad.png");
    let header = &png[..33]; // Signature and IHDR.
    let iend = &png[png.len() - 12..];

    let no_idat = [header, iend].concat();
    assert_refused(
        &tmp,
        &project_dir,
        "no-idat.png",
        &no_idat,
        "PNG without IDAT",
    );

    let huge_chunk = [header, &u32::MAX.to_be_bytes(), b"IDAT", iend].concat();
    assert_refused(
        &tmp,
        &project_dir,
        "huge-chunk.png",
        &huge_chunk,
        "PNG chunk longer than the file",
    );
}

#[cfg(unix)]
#[test]
fn adversarial_symlinked_image_sources_are_refused_before_anything_is_written() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");
    let project_dir = new_project(&tmp);
    let real = tmp.path().join("real.png");
    let bytes = fixture_bytes("a2_sample_quad.png");
    fs::write(&real, &bytes).expect("write image");

    let direct = tmp.path().join("direct.png");
    symlink(&real, &direct).expect("symlink");
    let chained = tmp.path().join("chained.png");
    symlink(&direct, &chained).expect("symlink to symlink");
    let dangling = tmp.path().join("dangling.png");
    symlink(tmp.path().join("gone.png"), &dangling).expect("dangling symlink");

    for link in [direct, chained, dangling] {
        for asset_name in [None, Some("renamed.png")] {
            let result = import_image_copy(&project_dir, &link, "media-link", asset_name);
            assert!(result.is_err(), "{} must be refused", link.display());
            assert_no_assets(&project_dir, &link.display().to_string());
        }
    }
    assert_eq!(
        fs::read(&real).expect("read image"),
        bytes,
        "link target changed"
    );

    import_image_copy(&project_dir, &real, "media-real", None).expect("the file itself imports");
}
