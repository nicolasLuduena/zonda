//! Compares two reference picture bundles or two images.
//!
//! Statuses:
//! - `identical`: every pixel and every scene/text line is equal.
//! - `only small differences`: pixels differ, but every channel delta is within `--max-delta`
//!   (default 2/255) and scene JSON, text sizes and line breaks are equal. Exits 0.
//! - `different`: a pixel exceeds the tolerance, or scene JSON / text sizes or line breaks differ.
//!   Exits 1.
//!
//! A bundle directory holds `pixels.rgba`, `meta.json` (`{"width":W,"height":H}`) and optionally
//! `scene.json` and `text.json`. Standalone `.png` images and raw `.rgba` files (with `--size`)
//! are also accepted. `--diff OUT.png` writes a picture with every differing pixel lit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Deserialize;
use zonda_render::{RgbaImageBuffer, decode_png_bytes, encode_png_bytes};

#[derive(Deserialize)]
struct Meta {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextReport {
    texts: Vec<TextMetric>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextMetric {
    kind: String,
    id: String,
    #[serde(default)]
    context: Option<String>,
    width: f32,
    height: f32,
    line_count: usize,
    glyph_count: usize,
    language: String,
    line_breaks: Vec<usize>,
    lines: Vec<String>,
}

struct Image {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

struct Bundle {
    image: Image,
    scene: Option<Vec<u8>>,
    text: Option<Vec<u8>>,
}

struct Options {
    max_delta: u8,
    diff_out: Option<PathBuf>,
    size: Option<(u32, u32)>,
    a: PathBuf,
    b: PathBuf,
}

enum LoadError {
    Usage(String),
    Io(String),
}

fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(options) => options,
        Err(err) => {
            eprintln!("{}", error_text(&err));
            return ExitCode::from(2);
        }
    };
    let a = match load_bundle(&options.a, options.size) {
        Ok(bundle) => bundle,
        Err(LoadError::Usage(msg)) | Err(LoadError::Io(msg)) => {
            eprintln!("compare: {msg}");
            return ExitCode::from(2);
        }
    };
    let b = match load_bundle(&options.b, options.size) {
        Ok(bundle) => bundle,
        Err(LoadError::Usage(msg)) | Err(LoadError::Io(msg)) => {
            eprintln!("compare: {msg}");
            return ExitCode::from(2);
        }
    };

    let mut reasons: Vec<String> = Vec::new();
    let mut scene_note = "same".to_string();
    let mut text_note = "same".to_string();

    match (&a.scene, &b.scene) {
        (None, None) => {}
        (Some(_), None) | (None, Some(_)) => {
            scene_note = "present on one side only".to_string();
            reasons.push(scene_note.clone());
        }
        (Some(left), Some(right)) if left == right => {}
        (Some(left), Some(right)) => {
            let detail = first_byte_difference(left, right);
            scene_note = format!("differs ({detail})");
            reasons.push(format!("scene JSON {scene_note}"));
        }
    }

    match (&a.text, &b.text) {
        (None, None) => {}
        (Some(_), None) | (None, Some(_)) => {
            text_note = "present on one side only".to_string();
            reasons.push(text_note.clone());
        }
        (Some(left), Some(right)) if left == right => {}
        (Some(left), Some(right)) => {
            let (note, problems) = compare_text(left, right);
            text_note = note;
            reasons.extend(problems);
        }
    }

    let same_size = a.image.width == b.image.width && a.image.height == b.image.height;
    let total_pixels = (a.image.width as usize).saturating_mul(a.image.height as usize);
    let mut differing: usize = 0;
    let mut largest: u8 = 0;
    let mut diff_pixels: Vec<u8> = Vec::new();
    if same_size {
        let pixel_count = total_pixels;
        diff_pixels.resize_with(pixel_count.saturating_mul(4), || 0);
        for idx in 0..pixel_count {
            let pa = &a.image.pixels[idx * 4..idx * 4 + 4];
            let pb = &b.image.pixels[idx * 4..idx * 4 + 4];
            let mut pixel_max = 0u8;
            for channel in 0..3 {
                let d = pa[channel].abs_diff(pb[channel]);
                pixel_max = pixel_max.max(d);
            }
            pixel_max = pixel_max.max(pa[3].abs_diff(pb[3]));
            if pixel_max > 0 {
                differing += 1;
                largest = largest.max(pixel_max);
            }
            let out = &mut diff_pixels[idx * 4..idx * 4 + 4];
            out[3] = 255;
            if pixel_max > 0 {
                let v = (64u16 + (u16::from(pixel_max) * 191 / 255)).min(255) as u8;
                out[0] = v;
                out[1] = v;
                out[2] = v;
            }
        }
    } else {
        reasons.push(format!(
            "image size differs: {}x{} vs {}x{}",
            a.image.width, a.image.height, b.image.width, b.image.height
        ));
    }
    if largest > options.max_delta {
        reasons.push(format!(
            "largest channel delta {largest}/255 exceeds tolerance {}/255",
            options.max_delta
        ));
    }

    let status = if !reasons.is_empty() {
        "different"
    } else if differing == 0 && same_size {
        "identical"
    } else {
        "only small differences"
    };

    println!("{status}");
    if same_size {
        if differing == 0 {
            println!("  pixels: 0 of {total_pixels} differ, largest channel delta 0/255");
        } else {
            println!(
                "  pixels: {differing} of {total_pixels} differ, largest channel delta {largest}/255 (tolerance {}/255)",
                options.max_delta
            );
        }
    } else {
        println!("  pixels: not compared because the sizes differ");
    }
    println!("  scene: {scene_note}");
    println!("  text: {text_note}");
    for reason in &reasons {
        println!("  reason: {reason}");
    }

    if let Some(diff_path) = &options.diff_out {
        if same_size && !diff_pixels.is_empty() {
            let image = RgbaImageBuffer::new(a.image.width, a.image.height, diff_pixels)
                .expect("valid diff image");
            let png = encode_png_bytes(&image).expect("encode diff png");
            if let Some(parent) = diff_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).expect("create diff folder");
            }
            fs::write(diff_path, png).expect("write diff png");
            println!("  diff picture: {}", diff_path.display());
        }
    }

    if status == "different" {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn parse_args() -> Result<Options, LoadError> {
    let mut max_delta = 2u8;
    let mut diff_out = None;
    let mut size = None;
    let mut positional = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-delta" => {
                let value = args
                    .next()
                    .ok_or_else(|| LoadError::Usage("--max-delta needs a value".into()))?;
                max_delta = value.parse::<u8>().map_err(|_| {
                    LoadError::Usage(format!("--max-delta expects 0..=255, got {value}"))
                })?;
            }
            "--diff" => {
                diff_out = Some(PathBuf::from(args.next().ok_or_else(|| {
                    LoadError::Usage("--diff needs an output path".into())
                })?));
            }
            "--size" => {
                let value = args
                    .next()
                    .ok_or_else(|| LoadError::Usage("--size needs WxH".into()))?;
                let (w, h) = value
                    .split_once('x')
                    .or_else(|| value.split_once('X'))
                    .ok_or_else(|| LoadError::Usage(format!("--size expects WxH, got {value}")))?;
                let width = w.parse::<u32>().map_err(|_| {
                    LoadError::Usage(format!("--size width is not a number: {value}"))
                })?;
                let height = h.parse::<u32>().map_err(|_| {
                    LoadError::Usage(format!("--size height is not a number: {value}"))
                })?;
                size = Some((width, height));
            }
            "-h" | "--help" => {
                return Err(LoadError::Usage(
                    "usage: compare [--max-delta N] [--diff OUT.png] [--size WxH] A B".into(),
                ));
            }
            other if other.starts_with('-') => {
                return Err(LoadError::Usage(format!("unknown option {other}")));
            }
            _ => positional.push(PathBuf::from(arg)),
        }
    }
    if positional.len() != 2 {
        return Err(LoadError::Usage(
            "usage: compare [--max-delta N] [--diff OUT.png] [--size WxH] A B".into(),
        ));
    }
    Ok(Options {
        max_delta,
        diff_out,
        size,
        a: positional.remove(0),
        b: positional.remove(0),
    })
}

fn error_text(err: &LoadError) -> String {
    match err {
        LoadError::Usage(msg) | LoadError::Io(msg) => format!("compare: {msg}"),
    }
}

fn load_bundle(path: &Path, size: Option<(u32, u32)>) -> Result<Bundle, LoadError> {
    if path.is_dir() {
        let meta_path = path.join("meta.json");
        let meta_bytes = fs::read(&meta_path)
            .map_err(|err| LoadError::Io(format!("cannot read {}: {err}", meta_path.display())))?;
        let meta: Meta = serde_json::from_slice(&meta_bytes).map_err(|err| {
            LoadError::Io(format!(
                "{} is not valid meta.json: {err}",
                meta_path.display()
            ))
        })?;
        let pixels_path = path.join("pixels.rgba");
        let pixels = fs::read(&pixels_path).map_err(|err| {
            LoadError::Io(format!("cannot read {}: {err}", pixels_path.display()))
        })?;
        let expected = (meta.width as usize)
            .checked_mul(meta.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| LoadError::Usage(format!("size overflows in {}", path.display())))?;
        if pixels.len() != expected {
            return Err(LoadError::Io(format!(
                "{} has {} bytes, expected {expected} for {}x{}",
                pixels_path.display(),
                pixels.len(),
                meta.width,
                meta.height
            )));
        }
        let scene = read_optional(&path.join("scene.json"))?;
        let text = read_optional(&path.join("text.json"))?;
        return Ok(Bundle {
            image: Image {
                width: meta.width,
                height: meta.height,
                pixels,
            },
            scene,
            text,
        });
    }
    let bytes = fs::read(path)
        .map_err(|err| LoadError::Io(format!("cannot read {}: {err}", path.display())))?;
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if extension.eq_ignore_ascii_case("png") {
        let decoded = decode_png_bytes(&bytes)
            .map_err(|err| LoadError::Io(format!("cannot decode {}: {err}", path.display())))?;
        return Ok(Bundle {
            image: Image {
                width: decoded.width,
                height: decoded.height,
                pixels: decoded.pixels,
            },
            scene: None,
            text: None,
        });
    }
    let Some((width, height)) = size else {
        return Err(LoadError::Usage(format!(
            "{} is not a PNG; raw RGBA needs --size WxH",
            path.display()
        )));
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| LoadError::Usage("size overflows".into()))?;
    if bytes.len() != expected {
        return Err(LoadError::Io(format!(
            "{} has {} bytes, expected {expected} for {width}x{height}",
            path.display(),
            bytes.len()
        )));
    }
    Ok(Bundle {
        image: Image {
            width,
            height,
            pixels: bytes,
        },
        scene: None,
        text: None,
    })
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, LoadError> {
    if !path.exists() {
        return Ok(None);
    }
    fs::read(path)
        .map(Some)
        .map_err(|err| LoadError::Io(format!("cannot read {}: {err}", path.display())))
}

fn first_byte_difference(a: &[u8], b: &[u8]) -> String {
    let common = a.len().min(b.len());
    for idx in 0..common {
        if a[idx] != b[idx] {
            return format!(
                "byte {idx} differs: {} vs {}",
                snippet(a, idx),
                snippet(b, idx)
            );
        }
    }
    format!("length differs: {} vs {} bytes", a.len(), b.len())
}

fn snippet(bytes: &[u8], at: usize) -> String {
    let start = at.saturating_sub(24);
    let end = (at + 24).min(bytes.len());
    let text = String::from_utf8_lossy(&bytes[start..end]).replace('\n', "\\n");
    format!("`{text}`")
}

fn compare_text(left: &[u8], right: &[u8]) -> (String, Vec<String>) {
    let left_report: TextReport = match serde_json::from_slice(left) {
        Ok(report) => report,
        Err(err) => {
            let msg = format!("left text.json is invalid: {err}");
            return (msg.clone(), vec![msg]);
        }
    };
    let right_report: TextReport = match serde_json::from_slice(right) {
        Ok(report) => report,
        Err(err) => {
            let msg = format!("right text.json is invalid: {err}");
            return (msg.clone(), vec![msg]);
        }
    };
    if left_report.texts.len() != right_report.texts.len() {
        let message = format!(
            "text count differs: {} vs {}",
            left_report.texts.len(),
            right_report.texts.len()
        );
        return (message.clone(), vec![message]);
    }
    let mut problems = Vec::new();
    for (index, (a, b)) in left_report
        .texts
        .iter()
        .zip(right_report.texts.iter())
        .enumerate()
    {
        let label = format!("{} {} ({})", a.kind, a.id, index);
        if a.kind != b.kind || a.id != b.id || a.context != b.context {
            problems.push(format!(
                "text {label} identity differs: {} vs {}",
                text_identity(a),
                text_identity(b)
            ));
            continue;
        }
        if a.line_breaks != b.line_breaks || a.lines != b.lines {
            problems.push(format!(
                "text {label} line breaks differ: {} -> {}",
                breaks_summary(a),
                breaks_summary(b)
            ));
        }
        if a.width.to_bits() != b.width.to_bits() || a.height.to_bits() != b.height.to_bits() {
            problems.push(format!(
                "text {label} size differs: {}x{} -> {}x{}",
                a.width, a.height, b.width, b.height
            ));
        }
        if a.line_count != b.line_count
            || a.glyph_count != b.glyph_count
            || a.language != b.language
        {
            problems.push(format!(
                "text {label} counts differ: {} lines/{} glyphs/{} -> {} lines/{} glyphs/{}",
                a.line_count, a.glyph_count, a.language, b.line_count, b.glyph_count, b.language
            ));
        }
    }
    if problems.is_empty() {
        (
            "same JSON; sizes and line breaks equal".to_string(),
            problems,
        )
    } else if problems.iter().all(|p| p.contains("line breaks differ")) {
        ("line breaks differ".to_string(), problems)
    } else {
        (format!("{} difference(s)", problems.len()), problems)
    }
}

fn text_identity(metric: &TextMetric) -> String {
    format!(
        "{} {} context {}",
        metric.kind,
        metric.id,
        metric.context.as_deref().unwrap_or("-")
    )
}

fn breaks_summary(metric: &TextMetric) -> String {
    format!("breaks {:?} lines {:?}", metric.line_breaks, metric.lines)
}

#[allow(dead_code)]
fn _png_roundtrip(value: &RgbaImageBuffer) -> Vec<u8> {
    encode_png_bytes(value).expect("encode")
}
