use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, ImageReader, Limits};
use zonda_doc::{MAX_CANVAS_DIMENSION, MAX_COPY_IMPORT_BYTES};

use crate::error::RenderError;

/// Default JPEG quality (1–100) for static raster and PDF image exports (`PSNR >= 35 dB`).
pub const DEFAULT_JPG_QUALITY: u8 = 92;

/// Straight (non-premultiplied) 8-bit sRGB RGBA pixel buffer in row-major order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImageBuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImageBuffer {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, RenderError> {
        if width == 0 || height == 0 || width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION
        {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(RenderError::InvalidDimensions { width, height })?;
        if pixels.len() != expected {
            return Err(RenderError::InvalidBufferLength {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

/// Quantitative image parity metrics comparing two RGBA8 images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParityMetrics {
    pub max_channel_delta: u8,
    pub psnr_db: f64,
}

/// Computes max per-channel absolute delta and PSNR (dB) between two identically sized RGBA8 images.
pub fn compare_rgba_images(
    a: &RgbaImageBuffer,
    b: &RgbaImageBuffer,
) -> Result<ParityMetrics, RenderError> {
    if a.width != b.width || a.height != b.height || a.pixels.len() != b.pixels.len() {
        return Err(RenderError::ImageDimensionMismatch {
            left: (a.width, a.height),
            right: (b.width, b.height),
        });
    }

    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    for (&lhs, &rhs) in a.pixels.iter().zip(b.pixels.iter()) {
        let diff = lhs.abs_diff(rhs);
        if diff > max_delta {
            max_delta = diff;
        }
        let d = f64::from(diff);
        sum_sq += d * d;
    }

    let psnr_db = if sum_sq == 0.0 {
        f64::INFINITY
    } else {
        let mse = sum_sq / (a.pixels.len() as f64);
        10.0 * ((255.0_f64 * 255.0_f64) / mse).log10()
    };

    Ok(ParityMetrics {
        max_channel_delta: max_delta,
        psnr_db,
    })
}

fn validate_rgba_buffer(img: &RgbaImageBuffer) -> Result<(), RenderError> {
    if img.width == 0
        || img.height == 0
        || img.width > MAX_CANVAS_DIMENSION
        || img.height > MAX_CANVAS_DIMENSION
    {
        return Err(RenderError::InvalidDimensions {
            width: img.width,
            height: img.height,
        });
    }
    let expected = (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(RenderError::InvalidDimensions {
            width: img.width,
            height: img.height,
        })?;
    if img.pixels.len() != expected {
        return Err(RenderError::InvalidBufferLength {
            expected,
            actual: img.pixels.len(),
        });
    }
    Ok(())
}

/// Converts a straight RGBA8 buffer into opaque RGB8 by compositing transparent pixels over white.
pub(crate) fn rgba8_to_rgb8_over_white(img: &RgbaImageBuffer) -> Result<Vec<u8>, RenderError> {
    validate_rgba_buffer(img)?;
    let pixel_count = (img.width as usize).saturating_mul(img.height as usize);
    let mut rgb = Vec::with_capacity(pixel_count.saturating_mul(3));
    for &[r, g, b, a] in img.pixels.as_chunks::<4>().0 {
        if a == 255 {
            rgb.extend_from_slice(&[r, g, b]);
        } else if a == 0 {
            rgb.extend_from_slice(&[255, 255, 255]);
        } else {
            let alpha = u16::from(a);
            let inv = 255u16.saturating_sub(alpha);
            let cr = ((u16::from(r) * alpha + 255u16 * inv + 127) / 255) as u8;
            let cg = ((u16::from(g) * alpha + 255u16 * inv + 127) / 255) as u8;
            let cb = ((u16::from(b) * alpha + 255u16 * inv + 127) / 255) as u8;
            rgb.extend_from_slice(&[cr, cg, cb]);
        }
    }
    Ok(rgb)
}

/// Deterministically encodes a straight RGBA8 buffer into PNG bytes.
pub fn encode_png_bytes(img: &RgbaImageBuffer) -> Result<Vec<u8>, RenderError> {
    validate_rgba_buffer(img)?;

    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(&img.pixels, img.width, img.height, ColorType::Rgba8.into())
        .map_err(|err| RenderError::ImageEncode {
            message: err.to_string(),
        })?;
    Ok(out)
}

/// Deterministically encodes a straight RGBA8 buffer into baseline JPEG bytes at `quality` (`1..=100`).
pub fn encode_jpg_bytes(img: &RgbaImageBuffer, quality: u8) -> Result<Vec<u8>, RenderError> {
    if quality == 0 || quality > 100 {
        return Err(RenderError::ImageEncode {
            message: format!("JPEG quality {quality} must be within 1..=100"),
        });
    }
    let rgb = rgba8_to_rgb8_over_white(img)?;
    let mut out = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .write_image(&rgb, img.width, img.height, ColorType::Rgb8.into())
        .map_err(|err| RenderError::ImageEncode {
            message: err.to_string(),
        })?;
    Ok(out)
}

/// Deterministically encodes a straight RGBA8 buffer into WebP (`VP8L`) bytes.
pub fn encode_webp_bytes(img: &RgbaImageBuffer) -> Result<Vec<u8>, RenderError> {
    validate_rgba_buffer(img)?;
    let mut out = Vec::new();
    let encoder = WebPEncoder::new_lossless(&mut out);
    encoder
        .write_image(&img.pixels, img.width, img.height, ColorType::Rgba8.into())
        .map_err(|err| RenderError::ImageEncode {
            message: err.to_string(),
        })?;
    Ok(out)
}

/// Decodes bounded image bytes (PNG, JPEG, WebP, BMP) into straight RGBA8 pixels with pre-decode
/// dimension & allocation limits.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<RgbaImageBuffer, RenderError> {
    decode_image_bytes_bounded(bytes)
}

/// Decodes bounded PNG bytes into straight RGBA8 pixels with pre-decode dimension & allocation limits.
pub fn decode_png_bytes(bytes: &[u8]) -> Result<RgbaImageBuffer, RenderError> {
    decode_image_bytes_bounded(bytes)
}

fn open_regular_file_readonly(path: &Path) -> Result<File, RenderError> {
    #[cfg(unix)]
    {
        use std::fs::OpenOptions;
        use std::os::unix::fs::OpenOptionsExt;

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|source| {
                if source.raw_os_error() == Some(libc::ELOOP) {
                    RenderError::ImageDecode {
                        message: format!(
                            "symlinks are not permitted for RGBA PNG file {}",
                            path.display()
                        ),
                    }
                } else {
                    RenderError::Io {
                        path: path.to_path_buf(),
                        source,
                    }
                }
            })?;
        Ok(file)
    }

    #[cfg(not(unix))]
    {
        let lstat = std::fs::symlink_metadata(path).map_err(|source| RenderError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if lstat.file_type().is_symlink() {
            return Err(RenderError::ImageDecode {
                message: format!(
                    "symlinks are not permitted for RGBA PNG file {}",
                    path.display()
                ),
            });
        }
        if !lstat.file_type().is_file() {
            return Err(RenderError::ImageDecode {
                message: format!("expected regular PNG file at {}", path.display()),
            });
        }
        File::open(path).map_err(|source| RenderError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Validates that `path` points to a non-empty, bounded RGBA PNG regular file (rejecting symlinks,
/// FIFOs, and non-regular files atomically via `O_NOFOLLOW | O_NONBLOCK` on Unix and post-open
/// `is_file()` verification; requiring PNG color type 6 with alpha channel, dimensions within
/// `1..=MAX_CANVAS_DIMENSION`, and a clean bounded full PNG decode).
///
/// Opens `path` strictly read-only and never mutates it on disk.
pub fn validate_rgba_png_file(path: &Path, max_bytes: u64) -> Result<(u32, u32), RenderError> {
    let limit = max_bytes.min(MAX_COPY_IMPORT_BYTES);
    let file = open_regular_file_readonly(path)?;
    let meta = file.metadata().map_err(|source| RenderError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(RenderError::ImageDecode {
            message: format!("expected regular PNG file at {}", path.display()),
        });
    }
    if meta.len() == 0 {
        return Err(RenderError::ImageDecode {
            message: "RGBA PNG file is empty".to_string(),
        });
    }
    if meta.len() > limit {
        return Err(RenderError::Doc(zonda_doc::DocError::AssetTooLarge {
            actual: meta.len(),
            max: limit,
        }));
    }

    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| RenderError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.is_empty() {
        return Err(RenderError::ImageDecode {
            message: "RGBA PNG file is empty".to_string(),
        });
    }
    if (bytes.len() as u64) > limit {
        return Err(RenderError::Doc(zonda_doc::DocError::AssetTooLarge {
            actual: bytes.len() as u64,
            max: limit,
        }));
    }

    // Strict PNG signature + IHDR chunk pre-check before invoking full decoder.
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let Some(header) = bytes.get(..33) else {
        return Err(RenderError::ImageDecode {
            message: "PNG file is truncated or invalid".to_string(),
        });
    };
    if header.get(0..8) != Some(PNG_SIG.as_slice()) {
        return Err(RenderError::ImageDecode {
            message: "file is not a valid PNG image".to_string(),
        });
    }
    let ihdr_len = u32::from_be_bytes([
        header.get(8).copied().unwrap_or(0),
        header.get(9).copied().unwrap_or(0),
        header.get(10).copied().unwrap_or(0),
        header.get(11).copied().unwrap_or(0),
    ]);
    if ihdr_len != 13 || header.get(12..16) != Some(b"IHDR".as_slice()) {
        return Err(RenderError::ImageDecode {
            message: "PNG missing valid IHDR header chunk".to_string(),
        });
    }
    let width = u32::from_be_bytes([
        header.get(16).copied().unwrap_or(0),
        header.get(17).copied().unwrap_or(0),
        header.get(18).copied().unwrap_or(0),
        header.get(19).copied().unwrap_or(0),
    ]);
    let height = u32::from_be_bytes([
        header.get(20).copied().unwrap_or(0),
        header.get(21).copied().unwrap_or(0),
        header.get(22).copied().unwrap_or(0),
        header.get(23).copied().unwrap_or(0),
    ]);
    if width == 0 || height == 0 || width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(RenderError::InvalidDimensions { width, height });
    }
    let color_type = header.get(25).copied().unwrap_or(0);
    if color_type != 6 {
        return Err(RenderError::ImageDecode {
            message: format!(
                "PNG must be RGBA with alpha channel (color type 6), found color type {color_type}"
            ),
        });
    }

    // Full bounded PNG decode to reject truncated IDAT streams, bad CRCs, or decompression bombs.
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_CANVAS_DIMENSION);
    limits.max_image_height = Some(MAX_CANVAS_DIMENSION);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);

    let decoded = reader.decode().map_err(|err| RenderError::ImageDecode {
        message: format!("PNG failed to decode: {err}"),
    })?;
    if !decoded.color().has_alpha() {
        return Err(RenderError::ImageDecode {
            message: "decoded PNG does not contain an alpha channel".to_string(),
        });
    }
    if decoded.width() != width || decoded.height() != height {
        return Err(RenderError::ImageDimensionMismatch {
            left: (width, height),
            right: (decoded.width(), decoded.height()),
        });
    }

    Ok((width, height))
}

/// Reads and decodes a bounded image file (`<= 25 MiB`) from disk into straight RGBA8 pixels.
pub(crate) fn decode_image_file_bounded(path: &Path) -> Result<RgbaImageBuffer, RenderError> {
    let file = File::open(path).map_err(|source| RenderError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| RenderError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(RenderError::ImageDecode {
            message: format!("expected regular image file at {}", path.display()),
        });
    }
    if meta.len() > MAX_COPY_IMPORT_BYTES {
        return Err(RenderError::Doc(zonda_doc::DocError::AssetTooLarge {
            actual: meta.len(),
            max: MAX_COPY_IMPORT_BYTES,
        }));
    }

    let mut buf = Vec::with_capacity(
        usize::try_from(meta.len())
            .unwrap_or(0)
            .min(MAX_COPY_IMPORT_BYTES as usize),
    );
    file.take(MAX_COPY_IMPORT_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|source| RenderError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if (buf.len() as u64) > MAX_COPY_IMPORT_BYTES {
        return Err(RenderError::Doc(zonda_doc::DocError::AssetTooLarge {
            actual: buf.len() as u64,
            max: MAX_COPY_IMPORT_BYTES,
        }));
    }
    decode_image_bytes_bounded(&buf)
}

fn decode_image_bytes_bounded(bytes: &[u8]) -> Result<RgbaImageBuffer, RenderError> {
    if (bytes.len() as u64) > MAX_COPY_IMPORT_BYTES {
        return Err(RenderError::Doc(zonda_doc::DocError::AssetTooLarge {
            actual: bytes.len() as u64,
            max: MAX_COPY_IMPORT_BYTES,
        }));
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| RenderError::ImageDecode {
            message: err.to_string(),
        })?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_CANVAS_DIMENSION);
    limits.max_image_height = Some(MAX_CANVAS_DIMENSION);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);

    let decoded = reader.decode().map_err(|err| RenderError::ImageDecode {
        message: err.to_string(),
    })?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    RgbaImageBuffer::new(width, height, rgba.into_raw())
}

/// Converts an IEEE-754 binary16 (half-float) bit pattern into `f32`.
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1);
    let exp = u32::from((bits >> 10) & 0x1F);
    let frac = u32::from(bits & 0x03FF);

    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign << 31
        } else {
            // Subnormal binary16 -> normalized binary32.
            let mut m = frac;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            let new_exp = (e + 127) as u32;
            (sign << 31) | (new_exp << 23) | (m << 13)
        }
    } else if exp == 31 {
        // Infinity or NaN.
        (sign << 31) | (0xFF << 23) | (frac << 13)
    } else {
        let new_exp = exp + 112;
        (sign << 31) | (new_exp << 23) | (frac << 13)
    };

    f32::from_bits(f32_bits)
}

/// Encodes a linear RGB channel in `[0.0, 1.0]` to sRGB `[0.0, 1.0]`.
pub(crate) fn linear_to_srgb_channel(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_to_f32_handles_common_values() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0xBC00), -1.0);
    }

    #[test]
    fn png_encode_decode_roundtrip_is_exact() {
        let img = RgbaImageBuffer::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 128, 255, 255, 255, 0,
            ],
        )
        .expect("valid buffer");
        let bytes = encode_png_bytes(&img).expect("encode");
        let decoded = decode_png_bytes(&bytes).expect("decode");
        assert_eq!(decoded, img);
    }

    #[test]
    fn jpg_and_webp_encode_decode_roundtrip_and_quality_bounds() {
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u8 {
            for x in 0..16u8 {
                pixels.extend_from_slice(&[x * 16, y * 16, 128, 255]);
            }
        }
        let img = RgbaImageBuffer::new(16, 16, pixels).expect("valid buffer");

        assert!(encode_jpg_bytes(&img, 0).is_err());
        assert!(encode_jpg_bytes(&img, 101).is_err());

        let jpg_bytes = encode_jpg_bytes(&img, DEFAULT_JPG_QUALITY).expect("encode jpg");
        assert!(jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        let jpg_decoded = decode_image_bytes(&jpg_bytes).expect("decode jpg");
        let jpg_metrics = compare_rgba_images(&img, &jpg_decoded).expect("compare jpg");
        assert!(
            jpg_metrics.psnr_db >= 35.0,
            "JPG PSNR below threshold: {:.2} dB",
            jpg_metrics.psnr_db
        );

        let webp_bytes = encode_webp_bytes(&img).expect("encode webp");
        assert!(webp_bytes.len() >= 12 && &webp_bytes[0..4] == b"RIFF" && &webp_bytes[8..12] == b"WEBP");
        let webp_decoded = decode_image_bytes(&webp_bytes).expect("decode webp");
        assert_eq!(webp_decoded, img);
    }

    #[test]
    fn rgba8_to_rgb8_over_white_flattens_alpha_deterministically() {
        let img = RgbaImageBuffer::new(
            2,
            1,
            vec![
                0, 0, 0, 0, // fully transparent -> white
                100, 50, 200, 255, // fully opaque -> exact
            ],
        )
        .expect("valid buffer");
        let rgb = rgba8_to_rgb8_over_white(&img).expect("flatten");
        assert_eq!(rgb, vec![255, 255, 255, 100, 50, 200]);
    }

    #[test]
    fn validate_rgba_png_file_accepts_rgba_and_rejects_rgb_empty_and_symlinks() {
        let dir = tempfile::TempDir::new().expect("tempdir");

        // 1. Valid RGBA PNG (color type 6) passes.
        let rgba_img =
            RgbaImageBuffer::new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 0]).expect("valid buffer");
        let rgba_bytes = encode_png_bytes(&rgba_img).expect("encode rgba png");
        let rgba_path = dir.path().join("valid_rgba.png");
        std::fs::write(&rgba_path, &rgba_bytes).expect("write rgba png");
        assert_eq!(
            validate_rgba_png_file(&rgba_path, MAX_COPY_IMPORT_BYTES).expect("valid rgba"),
            (2, 1)
        );

        // 2. Opaque RGB PNG (color type 2) is rejected with a generic message.
        let mut rgb_bytes = Vec::new();
        let rgb_enc = PngEncoder::new_with_quality(
            &mut rgb_bytes,
            CompressionType::Default,
            FilterType::Adaptive,
        );
        rgb_enc
            .write_image(&[255, 0, 0, 0, 255, 0], 2, 1, ColorType::Rgb8.into())
            .expect("encode rgb png");
        let rgb_path = dir.path().join("opaque_rgb.png");
        std::fs::write(&rgb_path, &rgb_bytes).expect("write rgb png");
        let rgb_err = validate_rgba_png_file(&rgb_path, MAX_COPY_IMPORT_BYTES)
            .expect_err("rgb png must fail");
        let rgb_msg = rgb_err.to_string();
        assert!(rgb_msg.contains("color type 2"), "unexpected err: {rgb_msg}");
        assert!(
            !rgb_msg.contains("matte_segment"),
            "generic render validator should not leak feature-specific wording: {rgb_msg}"
        );

        // 3. Empty file is rejected cleanly.
        let empty_path = dir.path().join("empty.png");
        std::fs::write(&empty_path, []).expect("write empty");
        assert!(validate_rgba_png_file(&empty_path, MAX_COPY_IMPORT_BYTES).is_err());

        // 4. Symlinks and FIFOs are rejected cleanly without blocking on Unix.
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;

            let link_path = dir.path().join("link_rgba.png");
            std::os::unix::fs::symlink(&rgba_path, &link_path).expect("create symlink");
            let sym_err = validate_rgba_png_file(&link_path, MAX_COPY_IMPORT_BYTES)
                .expect_err("symlink must fail");
            assert!(
                sym_err.to_string().contains("symlink"),
                "expected symlink rejection error, got: {sym_err}"
            );

            let fifo_path = dir.path().join("pipe_rgba.png");
            let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).expect("cstring fifo");
            // SAFETY: c_fifo is a valid NUL-terminated path in a private temp directory.
            let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
            assert_eq!(rc, 0, "mkfifo must succeed in temp dir");
            let fifo_err = validate_rgba_png_file(&fifo_path, MAX_COPY_IMPORT_BYTES)
                .expect_err("FIFO must be rejected without blocking");
            assert!(
                fifo_err.to_string().contains("regular PNG"),
                "expected non-regular file rejection for FIFO, got: {fifo_err}"
            );
        }
    }
}
