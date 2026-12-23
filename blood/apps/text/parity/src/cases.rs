//! Reads test cases, one a line: name, family, size, weight, alignment, widths, language and text,
//! split by tabs. Widths are `-` for none, or a list of `120`, `7.5` and `100..400/10`; every width
//! is a case of its own.
use std::path::{Path, PathBuf};

use zonda_doc::{
    ColorRgba, EvaluatedTextLayer, MediaKind, MediaStorage, Project, SmartMedia, TextAlignment,
    TextStyle, Transform2D, init_project_in_dir, load_project_dir, save_project_dir, sha256_bytes,
};

use crate::ProjectFonts;

pub struct Case {
    pub name: String,
    pub layer: EvaluatedTextLayer,
}

pub fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(tail) = rest.strip_prefix('n') {
            out.push('\n');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('\\') {
            out.push('\\');
            rest = tail;
        } else {
            let tail = rest.strip_prefix("u{").expect("\\n, \\\\ or \\u{..}");
            let end = tail.find('}').expect("a closing brace");
            let code = u32::from_str_radix(&tail[..end], 16).expect("hex");
            out.push(char::from_u32(code).expect("a character"));
            rest = &tail[end + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Writes every character that could upset a line of tab-separated text as `\u{..}`.
pub fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' => "\\n".to_string(),
            '\\' => "\\\\".to_string(),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                format!("\\u{{{:x}}}", u32::from(c))
            }
            c => c.to_string(),
        })
        .collect()
}

fn widths(list: &str) -> Vec<String> {
    list.split(',')
        .flat_map(|item| match item.split_once("..") {
            None => vec![item.to_string()],
            Some((from, rest)) => {
                let (to, step) = rest.split_once('/').expect("from..to/step");
                let [from, to, step] =
                    [from, to, step].map(|n| n.parse::<u32>().expect("a number"));
                (from..=to)
                    .step_by(step as usize)
                    .map(|n| n.to_string())
                    .collect()
            }
        })
        .collect()
}

/// One line for every case and width. The Blood program reads this form, so only Rust expands it.
pub fn expand(source: &str) -> String {
    let mut out = String::new();
    for line in source
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, family, size, weight, align, list, language, text] = fields[..] else {
            panic!("8 fields expected: {line}");
        };
        let widths = widths(list);
        for width in &widths {
            let name = if widths.len() == 1 {
                name.to_string()
            } else {
                format!("{name}@{width}")
            };
            out += &format!(
                "{name}\t{family}\t{size}\t{weight}\t{align}\t{width}\t{language}\t{text}\n"
            );
        }
    }
    out
}

pub fn read(expanded: &str) -> Vec<Case> {
    expanded
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            Case {
                name: f[0].to_string(),
                layer: EvaluatedTextLayer {
                    layer_id: "t".into(),
                    text: unescape(f[7]),
                    language: f[6].into(),
                    style: TextStyle {
                        font_family: f[1].into(),
                        font_size: f[2].parse().expect("size"),
                        font_weight: f[3].parse().expect("weight"),
                        color: ColorRgba::from_u8(255, 236, 200, 255),
                        alignment: match f[4] {
                            "left" => TextAlignment::Left,
                            "center" => TextAlignment::Center,
                            "right" => TextAlignment::Right,
                            "start" => TextAlignment::Start,
                            _ => TextAlignment::End,
                        },
                        max_width: (f[5] != "-").then(|| f[5].parse().expect("width")),
                    },
                    transform: Transform2D::identity(),
                    opacity: 1.0,
                },
            }
        })
        .collect()
}

/// Makes a Project in `dir` that owns the font files in `files`, in that order. With `rename`, the
/// fonts of the Liberation families become `Damagedfon` ones, which the bundled fonts don't win over.
pub fn project(dir: &Path, files: &[PathBuf], rename: bool) {
    let _ = std::fs::remove_dir_all(dir);
    let (dir, mut project) =
        init_project_in_dir(dir, "Fonts", "2026-12-22T10:00:00Z").expect("project");
    std::fs::create_dir_all(dir.join("assets")).expect("assets");
    for (i, file) in files.iter().enumerate() {
        let mut bytes = std::fs::read(file).expect("a font file");
        if rename {
            for wide in [false, true] {
                let spell = |name: &str| -> Vec<u8> {
                    name.bytes()
                        .flat_map(|b| if wide { vec![0, b] } else { vec![b] })
                        .collect()
                };
                let (from, to) = (spell("Liberation"), spell("Damagedfon"));
                for at in 0..bytes.len() - from.len() {
                    if bytes[at..].starts_with(&from) {
                        bytes[at..at + to.len()].copy_from_slice(&to);
                    }
                }
            }
        }
        let id = format!("font{i:02}");
        let asset_path = format!("assets/{id}.ttf");
        std::fs::write(dir.join(&asset_path), &bytes).expect("copy a font");
        project.media.insert(
            id.clone(),
            SmartMedia {
                id,
                kind: MediaKind::Font,
                storage: MediaStorage::CopiedAsset,
                asset_path,
                sha256: sha256_bytes(&bytes),
                size_bytes: bytes.len() as u64,
                width: 0,
                height: 0,
                duration: None,
            },
        );
    }
    save_project_dir(&dir, &project).expect("save");
}

/// The Project in `dir` and its fonts, or only the bundled ones without a `dir`.
pub fn open(dir: Option<&str>) -> (Option<(PathBuf, Project)>, ProjectFonts) {
    let opened = dir.map(|dir| load_project_dir(Path::new(dir)).expect("a Project"));
    let fonts = match &opened {
        Some((dir, project)) => ProjectFonts::load(dir, project),
        None => ProjectFonts::default(),
    };
    (opened, fonts)
}
