//! compare WIDTH HEIGHT MAX A B: the largest difference between two renders (.png, or raw BGRA8 or
//! RGBA16F texels) in steps of 1/255. Fails if it is over MAX. A .png may have more rows below: the
//! window's caption bar.
use std::process::ExitCode;

fn half(bytes: &[u8]) -> f32 {
    let bits = u16::from_le_bytes([bytes[0], bytes[1]]);
    let (exponent, mantissa) = (i32::from(bits >> 10 & 31), f32::from(bits & 1023));
    let value = match exponent {
        0 => mantissa * 2f32.powi(-24),
        _ => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15),
    };
    value.clamp(0.0, 1.0) * 255.0
}

fn load(path: &str, width: usize, height: usize) -> Vec<[f32; 3]> {
    let bytes = std::fs::read(path).expect("read");
    let pixels = width * height;
    let out: Vec<_> = if path.ends_with(".png") {
        let image = zonda_render::decode_png_bytes(&bytes).expect("decode");
        assert_eq!(image.width as usize, width, "{path} has another width");
        image
            .pixels
            .chunks(4)
            .take(pixels)
            .map(|p| [0, 1, 2].map(|c| f32::from(p[c])))
            .collect()
    } else if bytes.len() == pixels * 4 {
        bytes
            .chunks(4)
            .map(|p| [2, 1, 0].map(|c| f32::from(p[c])))
            .collect()
    } else {
        bytes
            .chunks(8)
            .map(|p| [0, 2, 4].map(|c| half(&p[c..])))
            .collect()
    };
    assert_eq!(out.len(), pixels, "{path} has another size");
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, width, height, allowed, a, b] = &args[..] else {
        eprintln!("usage: compare WIDTH HEIGHT MAX A B");
        return ExitCode::from(2);
    };
    let size = |s: &str| s.parse::<usize>().expect("a size");
    let (width, height) = (size(width), size(height));
    let pixels = width * height;
    let (mut worst, mut differ) = (0f32, 0usize);
    for (p, q) in load(a, width, height).iter().zip(&load(b, width, height)) {
        let most = (0..3).map(|c| (p[c] - q[c]).abs()).fold(0.0, f32::max);
        worst = worst.max(most);
        differ += usize::from(most > 0.0);
    }
    let ok = worst <= allowed.parse().expect("MAX");
    let verdict = if ok { "ok  " } else { "FAIL" };
    println!("{verdict} at most {worst:.3}/255 apart, {differ} of {pixels} pixels differ");
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
