use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageReader, Limits};
use zonda_doc::{MAX_CANVAS_DIMENSION, MAX_COPY_IMPORT_BYTES};

use crate::error::RenderError;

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

/// Deterministically encodes a straight RGBA8 buffer into PNG bytes.
pub fn encode_png_bytes(img: &RgbaImageBuffer) -> Result<Vec<u8>, RenderError> {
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

/// Decodes bounded PNG bytes into straight RGBA8 pixels with pre-decode dimension & allocation limits.
pub fn decode_png_bytes(bytes: &[u8]) -> Result<RgbaImageBuffer, RenderError> {
    decode_image_bytes_bounded(bytes)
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
}
