//! compare NAME RUST RUST_PICTURES BLOOD BLOOD_PICTURES SHEETS
//!
//! Compares two answers case by case and prints how much agrees. Exits with 1 when a line ends
//! somewhere else, a glyph or its font differs, a font is reported or replaced differently, or a
//! position is over a tenth of a pixel away.
//!
//! Pixels are only counted here. Rust moves the outlines of the bundled fonts onto whole pixels, so
//! texts that use one are counted apart. The other pictures go to SHEETS.rust.rgba and
//! SHEETS.blood.rgba, 1,024 pixels wide and one after another, placed alike, for
//! `harness/pictures/compare`; SHEETS.size has their size.
use std::collections::BTreeMap;

use text_parity::fnv;

const FAR: f32 = 0.1;

macro_rules! bundled {
    ($($name:literal)*) => {
        [$(include_bytes!(concat!("../../../../../../crates/zonda-render/fonts/Liberation", $name, ".ttf")).as_slice()),*]
    };
}
const BUNDLED: [&[u8]; 6] =
    bundled!("Sans-Regular" "Sans-Bold" "Serif-Regular" "Serif-Bold" "Mono-Regular" "Mono-Bold");

/// What is counted of some pictures, over the pixels that either program draws on.
#[derive(Default)]
struct Pixels {
    pictures: usize,
    equal: usize,
    inked: i64,
    sum: i64,
    largest: i64,
}

impl std::fmt::Display for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mean = self.sum as f64 / self.inked.max(1) as f64;
        write!(
            f,
            "{} pictures, {} of them equal, pixels {mean:.3} of 255 apart on average and {} at most",
            self.pictures, self.equal, self.largest
        )
    }
}

#[derive(Default)]
struct Case<'a> {
    name: &'a str,
    refused: Option<&'a str>,
    size: Vec<f32>,
    /// Start, end, then baseline, offset, advance and hanging white space.
    lines: Vec<([usize; 2], Vec<f32>)>,
    /// Font and glyph.
    glyphs: Vec<(&'a str, &'a str)>,
    places: Vec<[f32; 2]>,
    fallback: Option<&'a str>,
    picture: Option<([i64; 4], &'a [u8])>,
    drawn: Option<&'a str>,
}

fn bits(hex: &str) -> f32 {
    f32::from_bits(u32::from_str_radix(hex, 16).expect("the bits of a number"))
}

/// The cases, and first of all what is said about the fonts.
fn read<'a>(text: &'a str, mut pictures: &'a [u8]) -> (Vec<&'a str>, Vec<Case<'a>>) {
    let mut fonts = Vec::new();
    let mut cases: Vec<Case<'a>> = Vec::new();
    let mut font = "";
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "case" {
            cases.push(Case {
                name: f[1],
                ..Case::default()
            });
            continue;
        }
        if f[0] == "font" {
            fonts.push(line);
            continue;
        }
        let case = cases.last_mut().expect("a case first");
        match f[0] {
            "refused" => case.refused = Some(line),
            "box" | "measured" => case.size.extend(f[1..].iter().map(|v| bits(v))),
            "fallback" => case.fallback = Some(line),
            "line" => case.lines.push((
                [f[1].parse().unwrap(), f[2].parse().unwrap()],
                f[3..].iter().map(|v| bits(v)).collect(),
            )),
            "run" => font = f[1],
            "g" => {
                case.glyphs.push((font, f[1]));
                case.places.push([bits(f[2]), bits(f[3])]);
            }
            "not" => case.drawn = Some(line),
            "picture" if f[1] == "none" => case.drawn = Some(line),
            "picture" => {
                let n: Vec<i64> = f[1..5].iter().map(|v| v.parse().unwrap()).collect();
                let (picture, rest) = pictures.split_at((n[0] * n[1] * 4) as usize);
                pictures = rest;
                case.picture = Some(([n[0], n[1], n[2], n[3]], picture));
            }
            other => panic!("unknown line {other}"),
        }
    }
    (fonts, cases)
}

/// The pixel at a place counted from the corner of the text box. Pictures are white and clear there
/// where they draw nothing.
fn at((n, picture): &([i64; 4], &[u8]), x: i64, y: i64) -> [u8; 4] {
    let (x, y) = (x + n[2], y + n[3]);
    if x < 0 || y < 0 || x >= n[0] || y >= n[1] {
        return [255, 255, 255, 0];
    }
    let i = (y * n[0] + x) as usize * 4;
    picture[i..i + 4].try_into().unwrap()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [title, rust, rust_pictures, blood, blood_pictures, sheets] = &args[..] else {
        eprintln!("usage: see the top of compare.rs");
        std::process::exit(2);
    };
    let text = [rust, blood].map(|p| std::fs::read_to_string(p).expect("answers"));
    let pictures = [rust_pictures, blood_pictures].map(|p| std::fs::read(p).expect("pictures"));
    let (rust_fonts, rust) = read(&text[0], &pictures[0]);
    let (blood_fonts, blood) = read(&text[1], &pictures[1]);
    assert_eq!(rust.len(), blood.len(), "as many cases");

    let (mut lines, mut glyphs, mut exact, mut furthest) = (0, 0, 0, 0f32);
    let mut refused = 0;
    let bundled = BUNDLED.map(|font| format!("{:016x}", fnv(font)));
    let (mut hinted, mut plain) = (Pixels::default(), Pixels::default());
    let mut out = [Vec::new(), Vec::new()];
    let mut wrong: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    if rust_fonts != blood_fonts {
        wrong.insert("fonts are reported differently", blood_fonts);
    }
    for (r, b) in rust.iter().zip(&blood) {
        assert_eq!(r.name, b.name);
        let mut differs = |what| wrong.entry(what).or_default().push(r.name);
        if r.refused.is_some() || b.refused.is_some() {
            refused += 1;
            if r.refused != b.refused {
                differs("refused by one program or for another reason");
            }
            continue;
        }
        lines += r.lines.len();
        glyphs += r.glyphs.len();
        if !r.lines.iter().map(|l| l.0).eq(b.lines.iter().map(|l| l.0)) {
            differs("lines end elsewhere");
            continue;
        }
        if r.glyphs != b.glyphs {
            differs("other glyphs or fonts");
            continue;
        }
        if r.fallback != b.fallback {
            differs("another font fallback is reported");
        }
        let numbers = |c: &Case<'_>| -> Vec<f32> {
            let lines = c.lines.iter().flat_map(|l| l.1.clone());
            c.size.iter().copied().chain(lines).collect()
        };
        let apart = |a: &[f32], b: &[f32]| {
            assert_eq!(a.len(), b.len(), "as many numbers");
            a.iter()
                .zip(b)
                .map(|(a, b)| (a - b).abs())
                .fold(0f32, f32::max)
        };
        let far = apart(r.places.as_flattened(), b.places.as_flattened())
            .max(apart(&numbers(r), &numbers(b)));
        furthest = furthest.max(far);
        if !(far <= FAR) {
            differs("a position is too far away");
        }
        exact += r
            .places
            .iter()
            .zip(&b.places)
            .filter(|(a, b)| a == b)
            .count();
        if r.drawn != b.drawn {
            differs("drawn by one program only or not drawn for another reason");
        }
        if let (Some(m), Some(n)) = (&r.picture, &b.picture) {
            let is_hinted = r
                .glyphs
                .iter()
                .any(|g| bundled.iter().any(|name| name == g.0));
            let count = if is_hinted { &mut hinted } else { &mut plain };
            count.pictures += 1;
            count.equal += usize::from(m == n);
            let edge = |i: usize| (m.0[i] - m.0[i + 2]).max(n.0[i] - n.0[i + 2]);
            for y in -m.0[3].max(n.0[3])..edge(1) {
                for x in -m.0[2].max(n.0[2])..edge(0) {
                    let (p, q) = (at(m, x, y), at(n, x, y));
                    let apart = (i64::from(p[3]) - i64::from(q[3])).abs();
                    count.inked += i64::from(p[3] > 0 || q[3] > 0);
                    count.sum += apart;
                    count.largest = count.largest.max(apart);
                    if !is_hinted {
                        out[0].extend(p);
                        out[1].extend(q);
                    }
                }
            }
        }
    }
    println!(
        "{title}: {} cases ({refused} refused), {lines} lines, {glyphs} glyphs: {exact} at exactly the same place, the furthest number {furthest} px away",
        rust.len()
    );
    println!("  with a bundled font: {hinted}\n  without: {plain}");
    for (what, names) in &wrong {
        let some = names[..names.len().min(12)].join(" ");
        println!("  {what}: {} cases, such as {some}", names.len());
    }
    const ROW: usize = 1024 * 4;
    for (out, who) in out.iter_mut().zip(["rust", "blood"]) {
        out.resize(out.len().next_multiple_of(ROW).max(ROW), 0);
        std::fs::write(format!("{sheets}.{who}.rgba"), out).expect("write");
    }
    std::fs::write(
        format!("{sheets}.size"),
        format!("1024x{}", out[0].len() / ROW),
    )
    .expect("write");
    std::process::exit(i32::from(!wrong.is_empty()));
}
