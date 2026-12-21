use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{ColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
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

/// Maximum uncompressed RGBA8 byte allocation permitted when decoding an image (256 MiB / 64M pixels).
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

fn validate_decoded_rgba_dimensions(width: u32, height: u32) -> Result<(), RenderError> {
    if width == 0 || height == 0 || width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(RenderError::InvalidDimensions { width, height });
    }
    let rgba_bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);
    if rgba_bytes > MAX_IMAGE_DECODE_ALLOC_BYTES {
        return Err(RenderError::InvalidDimensions { width, height });
    }
    Ok(())
}

fn bounded_image_reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, RenderError> {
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
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    Ok(reader)
}

/// Validates and fully decodes bounded raster bytes strictly as PNG, JPEG, or WebP with pre-decode
/// dimension and allocation limits, returning `(width, height, canonical_extension)`.
///
/// Full pixel decoding guarantees that malformed bitstreams (for example header-only JPEGs without
/// scan data, truncated WebP payloads, or PNGs with corrupt IDAT chunks) are rejected before import.
pub fn validate_raster_image_bytes(bytes: &[u8]) -> Result<(u32, u32, &'static str), RenderError> {
    if bytes.is_empty() {
        return Err(RenderError::ImageDecode {
            message: "raster image payload is empty".to_string(),
        });
    }

    let header_reader = bounded_image_reader(bytes)?;
    let canonical_ext = match header_reader.format() {
        Some(ImageFormat::Png) => "png",
        Some(ImageFormat::Jpeg) => "jpg",
        Some(ImageFormat::WebP) => "webp",
        _ => {
            return Err(RenderError::ImageDecode {
                message: "raster image must be a valid PNG, JPEG, or WebP".to_string(),
            });
        }
    };
    let (hdr_w, hdr_h) = header_reader
        .into_dimensions()
        .map_err(|err| RenderError::ImageDecode {
            message: err.to_string(),
        })?;
    validate_decoded_rgba_dimensions(hdr_w, hdr_h)?;

    let reader = bounded_image_reader(bytes)?;
    let decoded = reader.decode().map_err(|err| RenderError::ImageDecode {
        message: err.to_string(),
    })?;
    let width = decoded.width();
    let height = decoded.height();
    validate_decoded_rgba_dimensions(width, height)?;
    Ok((width, height, canonical_ext))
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
    let (hdr_w, hdr_h) = bounded_image_reader(bytes)?
        .into_dimensions()
        .map_err(|err| RenderError::ImageDecode {
            message: err.to_string(),
        })?;
    validate_decoded_rgba_dimensions(hdr_w, hdr_h)?;

    let reader = bounded_image_reader(bytes)?;
    let decoded = reader.decode().map_err(|err| RenderError::ImageDecode {
        message: err.to_string(),
    })?;
    validate_decoded_rgba_dimensions(decoded.width(), decoded.height())?;
    let rgba = decoded.into_rgba8();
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
    fn validate_raster_image_bytes_accepts_png_jpg_webp_and_rejects_corrupt_or_bmp() {
        let img = RgbaImageBuffer::new(
            4,
            4,
            vec![
                200, 40, 20, 255, 10, 200, 30, 255, 20, 30, 200, 255, 255, 255, 255, 255, 10, 20,
                30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255, 130, 140, 150, 255,
                160, 170, 180, 255, 190, 200, 210, 255, 220, 230, 240, 255, 250, 240, 230, 255,
                220, 210, 200, 255, 190, 180, 170, 255, 160, 150, 140, 255,
            ],
        )
        .expect("valid 4x4 buffer");

        let png = encode_png_bytes(&img).expect("png");
        assert_eq!(validate_raster_image_bytes(&png).expect("ok png"), (4, 4, "png"));

        let jpg = encode_jpg_bytes(&img, DEFAULT_JPG_QUALITY).expect("jpg");
        assert_eq!(validate_raster_image_bytes(&jpg).expect("ok jpg"), (4, 4, "jpg"));

        let webp = encode_webp_bytes(&img).expect("webp");
        assert_eq!(validate_raster_image_bytes(&webp).expect("ok webp"), (4, 4, "webp"));

        // Scanless JPEG and empty payloads must fail full decode.
        let scanless_jpg = [0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x04, 0x00, 0x04, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xD9];
        assert!(validate_raster_image_bytes(&scanless_jpg).is_err());
        assert!(validate_raster_image_bytes(&[]).is_err());

        // BMP is unsupported by image_gen raster validation.
        let mut bmp = vec![0u8; 54];
        bmp[0] = b'B';
        bmp[1] = b'M';
        assert!(validate_raster_image_bytes(&bmp).is_err());
    }

    #[test]
    fn pre_decode_rgba_dimension_cap_accepts_8192_and_rejects_over_cap_grayscale_png_before_decode() {
        assert!(validate_decoded_rgba_dimensions(8192, 8192).is_ok());
        assert!(matches!(
            validate_decoded_rgba_dimensions(8193, 8193),
            Err(RenderError::InvalidDimensions {
                width: 8193,
                height: 8193
            })
        ));
        assert!(matches!(
            validate_decoded_rgba_dimensions(16384, 16384),
            Err(RenderError::InvalidDimensions {
                width: 16384,
                height: 16384
            })
        ));

        // Build a compact 16384x16384 Luma8 (grayscale) PNG header with valid IHDR CRC and no IDAT
        // scanlines: pre-decode dimension enforcement MUST return `InvalidDimensions` immediately
        // before attempting pixel allocation or IDAT decoding.
        fn png_crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
                }
            }
            !crc
        }

        let mut ihdr_type_and_data = Vec::with_capacity(17);
        ihdr_type_and_data.extend_from_slice(b"IHDR");
        ihdr_type_and_data.extend_from_slice(&16384u32.to_be_bytes());
        ihdr_type_and_data.extend_from_slice(&16384u32.to_be_bytes());
        ihdr_type_and_data.extend_from_slice(&[8, 0, 0, 0, 0]); // 8-bit grayscale (Luma8)
        let crc = png_crc32(&ihdr_type_and_data);

        let mut giant_luma_png = Vec::new();
        giant_luma_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        giant_luma_png.extend_from_slice(&13u32.to_be_bytes());
        giant_luma_png.extend_from_slice(&ihdr_type_and_data);
        giant_luma_png.extend_from_slice(&crc.to_be_bytes());
        // Empty IDAT chunk (with valid CRC) lets `png` finish header parsing without any scanlines
        // so `into_dimensions()` yields (16384, 16384) and our pre-decode cap rejects it cleanly.
        let idat_crc = png_crc32(b"IDAT");
        giant_luma_png.extend_from_slice(&0u32.to_be_bytes());
        giant_luma_png.extend_from_slice(b"IDAT");
        giant_luma_png.extend_from_slice(&idat_crc.to_be_bytes());

        assert!(
            matches!(
                validate_raster_image_bytes(&giant_luma_png),
                Err(RenderError::InvalidDimensions {
                    width: 16384,
                    height: 16384
                })
            ),
            "validate_raster_image_bytes must reject 16384x16384 grayscale PNG before pixel decode"
        );
        assert!(
            matches!(
                decode_image_bytes(&giant_luma_png),
                Err(RenderError::InvalidDimensions {
                    width: 16384,
                    height: 16384
                })
            ),
            "decode_image_bytes must reject 16384x16384 grayscale PNG before pixel decode"
        );
    }
}
