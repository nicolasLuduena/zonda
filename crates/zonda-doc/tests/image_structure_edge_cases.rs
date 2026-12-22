//! Truncated images whose remaining bytes still look complete at a glance.

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{DocError, import_image_copy, init_project_in_dir, probe_image_file};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    fs::read(fixtures.join(name)).expect("read fixture")
}

fn assert_refused(source: &Path, bytes: &[u8], label: &str) {
    fs::write(source, bytes).expect("write source");
    let result = probe_image_file(source);
    assert!(
        matches!(result, Err(DocError::InvalidImage { .. })),
        "{label}: expected InvalidImage, got {result:?}"
    );
}

#[test]
fn every_cut_of_a_gif_jpeg_or_bmp_is_refused() {
    let tmp = TempDir::new().expect("tempdir");
    for name in ["image_quad.gif", "image_quad.jpg", "image_quad.bmp"] {
        let bytes = fixture_bytes(name);
        let source = tmp.path().join(name);
        for len in 1..bytes.len() {
            assert_refused(&source, &bytes[..len], &format!("{name} cut to {len} bytes"));
        }
        fs::write(&source, &bytes).expect("write source");
        assert_eq!(
            probe_image_file(&source).map(|probe| (probe.0, probe.1)).ok(),
            Some((16, 6)),
            "{name}: complete image"
        );
    }
}

#[test]
fn cut_photo_with_an_embedded_preview_is_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj"), "Photos", "2026-12-22T10:00:00Z")
            .expect("init project");
    let jpeg = fixture_bytes("image_quad.jpg");

    // Cameras store a whole JPEG, end marker included, in the metadata of the photo.
    let mut photo = vec![0xFF, 0xD8, 0xFF, 0xE1];
    let segment_len = u16::try_from(jpeg.len() + 2).expect("preview fits a segment");
    photo.extend_from_slice(&segment_len.to_be_bytes());
    photo.extend_from_slice(&jpeg);
    photo.extend_from_slice(&jpeg[2..]);

    let source = tmp.path().join("photo.jpg");
    assert_refused(&source, &photo[..photo.len() - 20], "cut photo");
    assert!(import_image_copy(&project_dir, &source, "cut", None).is_err());

    fs::write(&source, &photo).expect("write photo");
    let media = import_image_copy(&project_dir, &source, "whole", None).expect("whole photo");
    assert_eq!((media.width, media.height), (16, 6));
}

#[test]
fn images_that_declare_more_data_than_they_hold_are_refused_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("hostile");

    let mut bmp = fixture_bytes("image_quad.bmp");
    bmp[18..22].copy_from_slice(&16_384i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&i32::to_le_bytes(-16_384));
    assert_refused(&source, &bmp, "BMP larger than its pixels");
    bmp[28..30].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_refused(&source, &bmp, "BMP with absurd bit depth");

    let gif = fixture_bytes("image_quad.gif");
    let no_image = [&gif[..10], &[0, 0, 0, 0x3B]].concat();
    assert_refused(&source, &no_image, "GIF without a picture");

    // Only the extended header, which holds the size.
    let webp = b"RIFF\x16\0\0\0WEBPVP8X\x0A\0\0\0\0\0\0\0\x0F\0\0\x05\0\0";
    assert_refused(&source, webp, "WebP without a picture");
}

#[test]
fn harmless_stray_bytes_do_not_make_an_image_incomplete() {
    let tmp = TempDir::new().expect("tempdir");
    let source = tmp.path().join("odd");

    let jpeg = fixture_bytes("image_quad.jpg");
    let scan = jpeg
        .windows(2)
        .position(|pair| pair == [0xFF, 0xDA])
        .expect("start of scan");
    let padded_jpeg = [&jpeg[..scan], &[0x20, 0x20, 0xFF, 0xFF], &jpeg[scan..]].concat();

    let gif = fixture_bytes("image_quad.gif");
    let padded_gif = [&gif[..gif.len() - 1], &[0, 0x3B]].concat();

    for bytes in [padded_jpeg, padded_gif] {
        fs::write(&source, bytes).expect("write source");
        let probe = probe_image_file(&source).expect("decoders accept this image");
        assert_eq!((probe.0, probe.1), (16, 6));
    }
}
