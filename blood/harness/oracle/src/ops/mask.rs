//! Inpaint & matte protocol validation, deterministic scanline mask rasterization, and bounded
//! PNG mask validation (`mask.*`).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use sha2::{Digest, Sha256};
use zonda_oracle_acp::error::DaemonError;
use zonda_oracle_acp::rasterize_inpaint_mask_png;
use zonda_proto::{
    InpaintEditRequest, InpaintEditResult, InpaintMask, InpaintMode, MatteForegroundHint,
    MatteSegmentRequest, MatteSegmentResult, ProtoError,
};

use super::{Table, answer, bad, bytes, missing, ok, text};
use crate::{Answer, Args};

pub const OPS: Table = &[
    ("mask.inpaint_proto", inpaint_proto),
    ("mask.matte_proto", matte_proto),
    ("mask.rasterize", rasterize),
    ("mask.validate_png", validate_png),
];

static NEXT_TEMP_MASK: AtomicU64 = AtomicU64::new(0);
static TEMP_PROJECT_ROOT: OnceLock<PathBuf> = OnceLock::new();

#[derive(Serialize)]
struct InpaintRequestSummary {
    effective_mode: InpaintMode,
    normalized_prompt: Option<String>,
    mask_kind: &'static str,
    request: InpaintEditRequest,
}

#[derive(Serialize)]
struct RasterizeSummary {
    width: u32,
    height: u32,
    color_type: &'static str,
    bit_depth: u8,
    white_pixels: u64,
    black_pixels: u64,
    pixels_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pixels_hex: Option<String>,
}

fn inpaint_proto(a: &Args) -> Answer {
    let mode = text(a, "mode")?;
    let raw = text(a, "text")?;
    match mode {
        "request" => {
            let result: Result<InpaintRequestSummary, ProtoError> = (|| {
                let req: InpaintEditRequest = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                req.validate()?;
                let effective_mode = req.effective_mode();
                let normalized_prompt = req.normalized_prompt().map(str::to_string);
                let mask_kind = req.mask.kind_str();
                Ok(InpaintRequestSummary {
                    effective_mode,
                    normalized_prompt,
                    mask_kind,
                    request: req,
                })
            })();
            answer(result)
        }
        "mask" => {
            let result: Result<InpaintMask, ProtoError> = (|| {
                let mask: InpaintMask = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                mask.validate()?;
                Ok(mask)
            })();
            answer(result)
        }
        "result" => {
            let result: Result<InpaintEditResult, ProtoError> = (|| {
                let res: InpaintEditResult = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                Ok(res)
            })();
            answer(result)
        }
        other => bad(format!("unknown mode `{other}`")),
    }
}

fn matte_proto(a: &Args) -> Answer {
    let mode = text(a, "mode")?;
    match mode {
        "request" => {
            let raw = bytes(a)?;
            answer(MatteSegmentRequest::from_json_bytes(&raw))
        }
        "hint" => {
            let raw = text(a, "text")?;
            let result: Result<MatteForegroundHint, ProtoError> = (|| {
                let hint: MatteForegroundHint = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                hint.validate()?;
                Ok(hint)
            })();
            answer(result)
        }
        "result" => {
            let raw = text(a, "text")?;
            let result: Result<MatteSegmentResult, ProtoError> = (|| {
                let res: MatteSegmentResult = serde_json::from_str(raw)
                    .map_err(|source| ProtoError::MalformedJson { source })?;
                res.validate()?;
                Ok(res)
            })();
            answer(result)
        }
        other => bad(format!("unknown mode `{other}`")),
    }
}

fn u32_arg(a: &Args, key: &str) -> Result<u32, crate::Fail> {
    let v = a
        .get(key)
        .and_then(|x| x.as_u64())
        .ok_or_else(|| missing(key))?;
    u32::try_from(v).map_err(|_| missing(key))
}

fn rasterize(a: &Args) -> Answer {
    let mask_json = text(a, "mask")?;
    let width = u32_arg(a, "width")?;
    let height = u32_arg(a, "height")?;

    let mask: InpaintMask = match serde_json::from_str(mask_json) {
        Ok(m) => m,
        Err(source) => return answer::<(), ProtoError>(Err(ProtoError::MalformedJson { source })),
    };

    let png_bytes = match rasterize_inpaint_mask_png(&mask, width, height, Path::new(".")) {
        Ok(b) => b,
        Err(err) => return answer::<(), DaemonError>(Err(err)),
    };

    let decoder = png::Decoder::new(Cursor::new(&png_bytes));
    let mut reader = match decoder.read_info() {
        Ok(r) => r,
        Err(e) => return bad(format!("oracle failed to read rasterized PNG info: {e}")),
    };
    let info = reader.info();
    let color_type = match info.color_type {
        png::ColorType::Grayscale => "grayscale",
        png::ColorType::Rgb => "rgb",
        png::ColorType::Indexed => "indexed",
        png::ColorType::GrayscaleAlpha => "grayscale_alpha",
        png::ColorType::Rgba => "rgba",
    };
    let bit_depth = info.bit_depth as u8;
    let out_w = info.width;
    let out_h = info.height;
    let buf_size = reader.output_buffer_size().unwrap_or(0);
    let mut buf = vec![0u8; buf_size];
    let frame = match reader.next_frame(&mut buf) {
        Ok(f) => f,
        Err(e) => return bad(format!("oracle failed to decode rasterized PNG: {e}")),
    };
    let pixels = &buf[..frame.buffer_size()];
    let mut white_pixels = 0u64;
    let mut black_pixels = 0u64;
    for &p in pixels {
        if p == 255 {
            white_pixels += 1;
        } else if p == 0 {
            black_pixels += 1;
        }
    }
    let digest = Sha256::digest(pixels);
    let pixels_sha256 = hex_lower(&digest);
    let pixels_hex = if pixels.len() <= 2048 {
        Some(hex_lower(pixels))
    } else {
        None
    };

    ok(RasterizeSummary {
        width: out_w,
        height: out_h,
        color_type,
        bit_depth,
        white_pixels,
        black_pixels,
        pixels_sha256,
        pixels_hex,
    })
}

fn validate_png(a: &Args) -> Answer {
    let data = bytes(a)?;
    let expected_width = u32_arg(a, "expected_width")?;
    let expected_height = u32_arg(a, "expected_height")?;

    let project_dir = temp_project_dir();
    let seq = NEXT_TEMP_MASK.fetch_add(1, Ordering::Relaxed);
    let file_name = format!("mask-{seq}.png");
    let full_path = project_dir.join(".zonda").join("cache").join(&file_name);
    if let Err(err) = fs::write(&full_path, &data) {
        return bad(format!("oracle temp mask write failed: {err}"));
    }
    let mask = InpaintMask::CacheMaskPath {
        path: format!(".zonda/cache/{file_name}"),
    };
    let res = rasterize_inpaint_mask_png(&mask, expected_width, expected_height, project_dir);
    let _ = fs::remove_file(&full_path);
    match res {
        Ok(_) => ok(true),
        Err(err) => answer::<(), DaemonError>(Err(err)),
    }
}

fn temp_project_dir() -> &'static Path {
    TEMP_PROJECT_ROOT.get_or_init(|| {
        let base = std::env::var_os("ZH_WORK")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let base = fs::canonicalize(&base).unwrap_or(base);
        let dir = base.join(format!("zonda-oracle-mask-{}", std::process::id()));
        let _ = fs::create_dir_all(dir.join(".zonda").join("cache"));
        fs::canonicalize(&dir).unwrap_or(dir)
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xF) as usize] as char);
    }
    out
}
