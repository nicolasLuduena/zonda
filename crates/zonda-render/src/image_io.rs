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

/// Maximum uncompressed RGBA8 byte allocation permitted when decoding an image (256 MiB / 64M pixels).
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of RIFF chunks inspected in a static WebP container.
const MAX_WEBP_RIFF_CHUNKS: usize = 64;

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

/// Strictly validates a static WebP RIFF container before invoking `image-webp`'s decoder.
///
/// Rejects animated WebP containers (`VP8X` animation bit, `ANIM`, `ANMF`), missing/duplicate
/// image bitstreams, malformed/truncated/trailing RIFF chunks, and bitstream dimensions that
/// disagree with the container header or exceed [`MAX_IMAGE_DECODE_ALLOC_BYTES`] — preventing
/// pre-decode OOM bombs and animated `ANMF`/`ALPH` decoder panics.
fn validate_static_webp_container(
    bytes: &[u8],
    expected_w: u32,
    expected_h: u32,
) -> Result<(), RenderError> {
    let invalid = |msg: &str| RenderError::ImageDecode {
        message: msg.to_string(),
    };

    validate_decoded_rgba_dimensions(expected_w, expected_h)?;

    if bytes.len() < 12
        || bytes.get(0..4) != Some(b"RIFF")
        || bytes.get(8..12) != Some(b"WEBP")
    {
        return Err(invalid("invalid WebP RIFF header"));
    }

    let riff_size_slice = bytes
        .get(4..8)
        .ok_or_else(|| invalid("truncated WebP RIFF size"))?;
    let riff_size_arr: [u8; 4] = riff_size_slice
        .try_into()
        .map_err(|_| invalid("invalid WebP RIFF size"))?;
    let riff_size = u32::from_le_bytes(riff_size_arr);
    if riff_size < 4 {
        return Err(invalid("WebP RIFF payload too small"));
    }
    let riff_size_usize =
        usize::try_from(riff_size).map_err(|_| invalid("WebP RIFF size overflow"))?;
    let riff_end = 8usize
        .checked_add(riff_size_usize)
        .ok_or_else(|| invalid("WebP RIFF end overflow"))?;
    if riff_end > bytes.len() {
        return Err(invalid("truncated WebP RIFF payload"));
    }

    let mut offset = 12usize;
    let mut chunk_count = 0usize;
    let mut seen_vp8x = false;
    let mut vp8x_has_alpha = false;
    let mut seen_alph = false;
    let mut image_chunk_count = 0usize;
    let mut image_is_lossless = false;

    while offset < riff_end {
        chunk_count = chunk_count.saturating_add(1);
        if chunk_count > MAX_WEBP_RIFF_CHUNKS {
            return Err(invalid("WebP container exceeds maximum allowed RIFF chunk count"));
        }

        let header_end = offset
            .checked_add(8)
            .ok_or_else(|| invalid("WebP chunk header overflow"))?;
        if header_end > riff_end {
            return Err(invalid("truncated WebP chunk header"));
        }
        let fourcc = bytes
            .get(offset..offset + 4)
            .ok_or_else(|| invalid("truncated WebP chunk FourCC"))?;
        let len_slice = bytes
            .get(offset + 4..header_end)
            .ok_or_else(|| invalid("truncated WebP chunk length"))?;
        let len_arr: [u8; 4] = len_slice
            .try_into()
            .map_err(|_| invalid("invalid WebP chunk length"))?;
        let chunk_len = usize::try_from(u32::from_le_bytes(len_arr))
            .map_err(|_| invalid("WebP chunk length overflow"))?;

        let payload_end = header_end
            .checked_add(chunk_len)
            .ok_or_else(|| invalid("WebP chunk payload overflow"))?;
        if payload_end > riff_end {
            return Err(invalid("truncated WebP chunk payload"));
        }
        let payload = bytes
            .get(header_end..payload_end)
            .ok_or_else(|| invalid("truncated WebP chunk payload slice"))?;

        let padded_len = chunk_len
            .checked_add(chunk_len & 1)
            .ok_or_else(|| invalid("WebP chunk padding overflow"))?;
        let next_offset = header_end
            .checked_add(padded_len)
            .ok_or_else(|| invalid("WebP next chunk offset overflow"))?;
        if next_offset > bytes.len() {
            return Err(invalid("truncated WebP chunk padding byte"));
        }

        match fourcc {
            b"ANIM" | b"ANMF" => {
                return Err(invalid("animated WebP images are not supported"));
            }
            b"VP8X" => {
                if seen_vp8x || chunk_count != 1 || image_chunk_count > 0 || seen_alph {
                    return Err(invalid("duplicate or misplaced WebP VP8X chunk"));
                }
                if payload.len() != 10 {
                    return Err(invalid("invalid WebP VP8X chunk length"));
                }
                let flags = *payload
                    .first()
                    .ok_or_else(|| invalid("truncated WebP VP8X flags"))?;
                if (flags & 0x02) != 0 {
                    return Err(invalid("animated WebP images are not supported"));
                }
                vp8x_has_alpha = (flags & 0x10) != 0;

                let dims = payload
                    .get(4..10)
                    .ok_or_else(|| invalid("truncated WebP VP8X dimensions"))?;
                let d0 = u32::from(*dims.first().ok_or_else(|| invalid("VP8X dim"))?);
                let d1 = u32::from(*dims.get(1).ok_or_else(|| invalid("VP8X dim"))?);
                let d2 = u32::from(*dims.get(2).ok_or_else(|| invalid("VP8X dim"))?);
                let d3 = u32::from(*dims.get(3).ok_or_else(|| invalid("VP8X dim"))?);
                let d4 = u32::from(*dims.get(4).ok_or_else(|| invalid("VP8X dim"))?);
                let d5 = u32::from(*dims.get(5).ok_or_else(|| invalid("VP8X dim"))?);
                let canvas_w = (d0 | (d1 << 8) | (d2 << 16))
                    .checked_add(1)
                    .ok_or_else(|| invalid("WebP VP8X width overflow"))?;
                let canvas_h = (d3 | (d4 << 8) | (d5 << 16))
                    .checked_add(1)
                    .ok_or_else(|| invalid("WebP VP8X height overflow"))?;
                validate_decoded_rgba_dimensions(canvas_w, canvas_h)?;
                if canvas_w != expected_w || canvas_h != expected_h {
                    return Err(RenderError::InvalidDimensions {
                        width: canvas_w,
                        height: canvas_h,
                    });
                }
                seen_vp8x = true;
            }
            b"ALPH" => {
                if !seen_vp8x || !vp8x_has_alpha || seen_alph || image_chunk_count > 0 {
                    return Err(invalid("misplaced or unexpected WebP ALPH chunk"));
                }
                let header = *payload
                    .first()
                    .ok_or_else(|| invalid("empty WebP ALPH chunk"))?;
                let compression = header & 0x03;
                match compression {
                    0 => {
                        let expected_alpha_bytes = u64::from(expected_w)
                            .saturating_mul(u64::from(expected_h))
                            .saturating_add(1);
                        if (payload.len() as u64) != expected_alpha_bytes {
                            return Err(invalid("WebP uncompressed ALPH payload length mismatch"));
                        }
                    }
                    1 => {
                        if payload.len() < 2 {
                            return Err(invalid("truncated WebP lossless ALPH payload"));
                        }
                    }
                    _ => {
                        return Err(invalid("unsupported WebP ALPH compression method"));
                    }
                }
                seen_alph = true;
            }
            b"VP8 " => {
                image_chunk_count = image_chunk_count.saturating_add(1);
                if image_chunk_count > 1 {
                    return Err(invalid("multiple image chunks in static WebP container"));
                }
                if payload.len() < 10 {
                    return Err(invalid("truncated WebP VP8 bitstream header"));
                }
                let frame_tag_0 = *payload
                    .first()
                    .ok_or_else(|| invalid("truncated VP8 frame tag"))?;
                if (frame_tag_0 & 0x01) != 0 {
                    return Err(invalid("WebP VP8 frame is not a keyframe"));
                }
                if payload.get(3..6) != Some(&[0x9D, 0x01, 0x2A]) {
                    return Err(invalid("invalid WebP VP8 keyframe start code"));
                }
                let w_bytes: [u8; 2] = payload
                    .get(6..8)
                    .ok_or_else(|| invalid("truncated VP8 width"))?
                    .try_into()
                    .map_err(|_| invalid("invalid VP8 width"))?;
                let h_bytes: [u8; 2] = payload
                    .get(8..10)
                    .ok_or_else(|| invalid("truncated VP8 height"))?
                    .try_into()
                    .map_err(|_| invalid("invalid VP8 height"))?;
                let vp8_w = u32::from(u16::from_le_bytes(w_bytes) & 0x3FFF);
                let vp8_h = u32::from(u16::from_le_bytes(h_bytes) & 0x3FFF);
                validate_decoded_rgba_dimensions(vp8_w, vp8_h)?;
                if vp8_w != expected_w || vp8_h != expected_h {
                    return Err(RenderError::InvalidDimensions {
                        width: vp8_w,
                        height: vp8_h,
                    });
                }
            }
            b"VP8L" => {
                image_chunk_count = image_chunk_count.saturating_add(1);
                if image_chunk_count > 1 {
                    return Err(invalid("multiple image chunks in static WebP container"));
                }
                if seen_alph {
                    return Err(invalid("WebP ALPH chunk is invalid with VP8L bitstream"));
                }
                if payload.len() < 5 {
                    return Err(invalid("truncated WebP VP8L bitstream header"));
                }
                if payload.first().copied() != Some(0x2F) {
                    return Err(invalid("invalid WebP VP8L signature byte"));
                }
                let bits_arr: [u8; 4] = payload
                    .get(1..5)
                    .ok_or_else(|| invalid("truncated VP8L dimensions"))?
                    .try_into()
                    .map_err(|_| invalid("invalid VP8L dimensions"))?;
                let bits = u32::from_le_bytes(bits_arr);
                let vp8l_w = (bits & 0x3FFF) + 1;
                let vp8l_h = ((bits >> 14) & 0x3FFF) + 1;
                validate_decoded_rgba_dimensions(vp8l_w, vp8l_h)?;
                if vp8l_w != expected_w || vp8l_h != expected_h {
                    return Err(RenderError::InvalidDimensions {
                        width: vp8l_w,
                        height: vp8l_h,
                    });
                }
                image_is_lossless = true;
            }
            _ => {}
        }

        offset = next_offset;
    }

    if offset != bytes.len() {
        return Err(invalid("WebP container has trailing bytes past RIFF size"));
    }
    if image_chunk_count != 1 {
        return Err(invalid("WebP container missing static image bitstream chunk"));
    }
    if seen_alph && image_is_lossless {
        return Err(invalid("WebP ALPH chunk is invalid with VP8L bitstream"));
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
    let format = header_reader.format();
    let canonical_ext = match format {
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
    if format == Some(ImageFormat::WebP) {
        validate_static_webp_container(bytes, hdr_w, hdr_h)?;
    }

    let reader = bounded_image_reader(bytes)?;
    let decoded = reader.decode().map_err(|err| RenderError::ImageDecode {
        message: err.to_string(),
    })?;
    let width = decoded.width();
    let height = decoded.height();
    validate_decoded_rgba_dimensions(width, height)?;
    Ok((width, height, canonical_ext))
}

/// Reads a bounded image file (`<= 25 MiB`) from disk.
pub(crate) fn read_image_file_bounded(path: &Path) -> Result<Vec<u8>, RenderError> {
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
    Ok(buf)
}

/// Returns `true` for a JPEG without its end marker, as when it is still being written.
///
/// The decoder accepts such a file and fills the missing part with gray.
pub(crate) fn is_cut_off_jpeg(bytes: &[u8]) -> bool {
    let Some(mut rest) = bytes.strip_prefix(&[0xFF, 0xD8]) else {
        return false;
    };
    loop {
        rest = match rest {
            [0xFF, 0xD9, ..] => return false,
            // Not a segment: an escaped 0xFF in the compressed pixels, or a marker without data.
            [0xFF, 0x00 | 0x01 | 0xD0..=0xD7, after @ ..] => after,
            [0xFF, 0xFF, ..] => rest.get(1..).unwrap_or_default(),
            // Skipped by its length, because a thumbnail inside it has its own end marker.
            [0xFF, _, after @ ..] => {
                let [high, low, ..] = after else {
                    return true;
                };
                let length = usize::from(u16::from_be_bytes([*high, *low]));
                after.get(length..).unwrap_or_default()
            }
            [_, after @ ..] => after,
            [] => return true,
        };
    }
}

/// Decodes a bounded image into straight RGBA8 pixels.
pub(crate) fn decode_image_bytes_bounded(bytes: &[u8]) -> Result<RgbaImageBuffer, RenderError> {
    let header_reader = bounded_image_reader(bytes)?;
    let format = header_reader.format();
    let (hdr_w, hdr_h) = header_reader
        .into_dimensions()
        .map_err(|err| RenderError::ImageDecode {
            message: err.to_string(),
        })?;
    validate_decoded_rgba_dimensions(hdr_w, hdr_h)?;
    if format == Some(ImageFormat::WebP) {
        validate_static_webp_container(bytes, hdr_w, hdr_h)?;
    }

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
    fn a_jpeg_is_cut_off_until_its_last_byte_is_written() {
        let pixels = (0..64 * 64).flat_map(|i| [(i % 251) as u8, (i / 64) as u8, 77, 255]);
        let image = RgbaImageBuffer::new(64, 64, pixels.collect()).expect("valid buffer");
        let mut jpeg = encode_jpg_bytes(&image, 90).expect("encode jpg");
        // A metadata segment with a thumbnail, whose own end marker does not count.
        let thumbnail = [0xFF, 0xE1, 0, 8, 0xFF, 0xD8, 0xFF, 0xD9, 0, 0];
        jpeg.splice(2..2, thumbnail);

        for written in 2..jpeg.len() {
            assert!(is_cut_off_jpeg(&jpeg[..written]), "{written} of {}", jpeg.len());
        }
        assert!(!is_cut_off_jpeg(&jpeg));
        jpeg.extend_from_slice(b"some cameras append data");
        assert!(!is_cut_off_jpeg(&jpeg));
        assert!(!is_cut_off_jpeg(b"\x89PNG"));
    }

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

    #[test]
    fn webp_pre_decode_validator_blocks_vp8x_oom_bomb_animated_anmf_panic_and_malformed_chunks() {
        fn build_riff_webp(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(b"WEBP");
            for (fourcc, payload) in chunks {
                body.extend_from_slice(*fourcc);
                body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                body.extend_from_slice(payload);
                if (payload.len() & 1) == 1 {
                    body.push(0);
                }
            }
            let mut out = Vec::with_capacity(8 + body.len());
            out.extend_from_slice(b"RIFF");
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
            out
        }

        fn vp8x_payload(flags: u8, width: u32, height: u32) -> [u8; 10] {
            let wm1 = width - 1;
            let hm1 = height - 1;
            [
                flags,
                0,
                0,
                0,
                (wm1 & 0xFF) as u8,
                ((wm1 >> 8) & 0xFF) as u8,
                ((wm1 >> 16) & 0xFF) as u8,
                (hm1 & 0xFF) as u8,
                ((hm1 >> 8) & 0xFF) as u8,
                ((hm1 >> 16) & 0xFF) as u8,
            ]
        }

        fn vp8_keyframe_header(width: u16, height: u16) -> [u8; 10] {
            let w_le = (width & 0x3FFF).to_le_bytes();
            let h_le = (height & 0x3FFF).to_le_bytes();
            [0x10, 0x00, 0x00, 0x9D, 0x01, 0x2A, w_le[0], w_le[1], h_le[0], h_le[1]]
        }

        // 1. Valid static WebP (lossless VP8L from encoder) passes both paths cleanly.
        let valid_img = RgbaImageBuffer::new(
            4,
            4,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255, 255, 0, 255, 255,
                0, 255, 255, 255, 128, 128, 128, 255, 0, 0, 0, 255, 10, 20, 30, 255, 40, 50, 60,
                255, 70, 80, 90, 255, 100, 110, 120, 255, 130, 140, 150, 255, 160, 170, 180, 255,
                190, 200, 210, 255, 220, 230, 240, 255,
            ],
        )
        .expect("valid 4x4");
        let valid_webp = encode_webp_bytes(&valid_img).expect("encode webp");
        assert_eq!(
            validate_raster_image_bytes(&valid_webp).expect("valid static webp must pass"),
            (4, 4, "webp")
        );
        assert_eq!(
            decode_image_bytes(&valid_webp).expect("decode valid static webp"),
            valid_img
        );

        // 2. Static VP8X (1x1) + VP8 keyframe (16383x16383) OOM bomb MUST fail pre-decode without
        //    allocating 384 MiB inside `image-webp`.
        let oom_bomb = build_riff_webp(&[
            (b"VP8X", &vp8x_payload(0x00, 1, 1)),
            (b"VP8 ", &vp8_keyframe_header(16383, 16383)),
        ]);
        assert!(
            matches!(
                validate_raster_image_bytes(&oom_bomb),
                Err(RenderError::InvalidDimensions {
                    width: 16383,
                    height: 16383
                })
            ),
            "VP8X 1x1 + VP8 16383x16383 OOM bomb must be rejected pre-decode"
        );
        assert!(
            matches!(
                decode_image_bytes(&oom_bomb),
                Err(RenderError::InvalidDimensions {
                    width: 16383,
                    height: 16383
                })
            ),
            "decode_image_bytes must reject VP8X 1x1 + VP8 16383x16383 OOM bomb pre-decode"
        );

        // 3. Animated WebP (VP8X 1x1 + ANIM + ANMF 1x1 + ALPH 1x1 + VP8 2x2) MUST fail pre-decode
        //    cleanly without panicking inside `image-webp`.
        let mut anmf_payload = Vec::new();
        anmf_payload.extend_from_slice(&[0u8; 16]); // 16-byte ANMF header (x=0,y=0,w=1,h=1,dur=0,flags=0)
        anmf_payload.extend_from_slice(b"ALPH");
        anmf_payload.extend_from_slice(&2u32.to_le_bytes());
        anmf_payload.extend_from_slice(&[0x00, 0xFF]); // raw 1x1 alpha
        let vp8_2x2 = vp8_keyframe_header(2, 2);
        anmf_payload.extend_from_slice(b"VP8 ");
        anmf_payload.extend_from_slice(&(vp8_2x2.len() as u32).to_le_bytes());
        anmf_payload.extend_from_slice(&vp8_2x2);
        let animated_panic_payload = build_riff_webp(&[
            (b"VP8X", &vp8x_payload(0x12, 1, 1)), // Animation (0x02) + Alpha (0x10)
            (b"ANIM", &[0, 0, 0, 0, 0, 0]),
            (b"ANMF", &anmf_payload),
        ]);
        assert!(
            validate_raster_image_bytes(&animated_panic_payload).is_err(),
            "animated WebP ANMF/ALPH payload must be rejected cleanly without panicking"
        );
        assert!(
            decode_image_bytes(&animated_panic_payload).is_err(),
            "decode_image_bytes must reject animated WebP ANMF/ALPH payload without panicking"
        );

        // 4. Truncated, odd-padded-overflow, trailing-garbage, and missing-bitstream RIFF payloads
        //    must all return Err cleanly without panicking.
        let truncated_chunk = [
            b'R', b'I', b'F', b'F', 20, 0, 0, 0, b'W', b'E', b'B', b'P', b'V', b'P', b'8', b' ',
            0xFF, 0xFF, 0xFF, 0x7F,
        ];
        assert!(validate_raster_image_bytes(&truncated_chunk).is_err());
        assert!(decode_image_bytes(&truncated_chunk).is_err());

        let header_only_vp8x = build_riff_webp(&[(b"VP8X", &vp8x_payload(0x00, 4, 4))]);
        assert!(validate_raster_image_bytes(&header_only_vp8x).is_err());
        assert!(decode_image_bytes(&header_only_vp8x).is_err());

        let mut trailing_garbage = valid_webp.clone();
        trailing_garbage.extend_from_slice(b"JUNK\x04\x00\x00\x00ABCD");
        assert!(validate_raster_image_bytes(&trailing_garbage).is_err());
        assert!(decode_image_bytes(&trailing_garbage).is_err());

        let alph_with_vp8l = build_riff_webp(&[
            (b"VP8X", &vp8x_payload(0x10, 1, 1)),
            (b"ALPH", &[0x00, 0xFF]),
            (b"VP8L", &[0x2F, 0x00, 0x00, 0x00, 0x00]),
        ]);
        assert!(validate_raster_image_bytes(&alph_with_vp8l).is_err());
        assert!(decode_image_bytes(&alph_with_vp8l).is_err());
    }
}
