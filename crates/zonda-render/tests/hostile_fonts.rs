//! Small, valid Project fonts built to make rendering slow must finish quickly or be refused.

use std::fs;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, MediaKind, MediaStorage,
    SmartMedia, TextAlignment, TextStyle, Transform2D, font_family_name, init_project_in_dir,
    sha256_bytes,
};
use zonda_render::{
    MAX_TEXT_GLYPHS, OffscreenGpu, ProjectFonts, RenderError, RgbaImageBuffer, SceneRenderer,
    ViewportDrawParams, measure_text,
};

/// Generous for a debug build on a busy machine; these fonts took minutes without the limits.
const TIME_LIMIT: Duration = Duration::from_secs(20);

fn push_u16(out: &mut Vec<u8>, values: &[u16]) {
    out.extend(values.iter().flat_map(|value| value.to_be_bytes()));
}

fn set_u16(table: &mut [u8], at: usize, value: u16) {
    table[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

/// A one-contour glyph with `points` corners zigzagging over the full em height.
fn simple_glyph(points: u16, instructions: &[u8]) -> Vec<u8> {
    let mut glyph = Vec::new();
    push_u16(&mut glyph, &[1, 0, 0, 1000, 700, points - 1]);
    push_u16(&mut glyph, &[instructions.len() as u16]);
    glyph.extend_from_slice(instructions);
    glyph.extend(std::iter::repeat_n(1_u8, usize::from(points)));
    let last = points - 1;
    let x = |i: u16| (u32::from(i) * 1000 / u32::from(last)) as i16;
    let y = |i: u16| if i.is_multiple_of(2) { 0_i16 } else { 700 };
    for coordinate in [&x as &dyn Fn(u16) -> i16, &y] {
        let mut previous = 0;
        for i in 0..points {
            glyph.extend_from_slice(&(coordinate(i) - previous).to_be_bytes());
            previous = coordinate(i);
        }
    }
    glyph
}

/// A glyph that draws `component` `count` times.
fn composite_glyph(component: u16, count: usize) -> Vec<u8> {
    const ARGS_ARE_XY: u16 = 0x0002;
    const MORE_COMPONENTS: u16 = 0x0020;
    let mut glyph = Vec::new();
    push_u16(&mut glyph, &[u16::MAX, 0, 0, 1000, 700]);
    for index in 1..=count {
        let more = if index < count { MORE_COMPONENTS } else { 0 };
        push_u16(&mut glyph, &[ARGS_ARE_XY | more, component, 0]);
    }
    glyph
}

/// Rebuilds the block fixture so characters from `!` on select `glyphs` in order (glyph id 2 on).
fn font_with_glyphs(glyphs: &[Vec<u8>]) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fonts/zonda-fixture-block.ttf");
    let source = fs::read(path).expect("read fixture");
    let table_count = usize::from(u16::from_be_bytes([source[4], source[5]]));
    let mut tables: Vec<(Vec<u8>, Vec<u8>)> = (0..table_count)
        .map(|index| {
            let record = 12 + 16 * index;
            let offset = u32_at(&source, record + 8);
            let length = u32_at(&source, record + 12);
            (
                source[record..record + 4].to_vec(),
                source[offset..offset + length].to_vec(),
            )
        })
        .collect();

    // Glyph ids 0 and 1 stay empty.
    let mut glyf = Vec::new();
    let mut loca = vec![0_u8; 12];
    for glyph in glyphs {
        glyf.extend_from_slice(glyph);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    }
    let mut cmap = Vec::new();
    push_u16(&mut cmap, &[0, 1, 3, 10, 0, 12, 12, 0]);
    for value in [28, 0, 1, 0x21, 0x20 + glyphs.len() as u32, 2] {
        cmap.extend_from_slice(&u32::to_be_bytes(value));
    }
    for (tag, table) in &mut tables {
        match tag.as_slice() {
            b"glyf" => *table = glyf.clone(),
            b"loca" => *table = loca.clone(),
            b"cmap" => *table = cmap.clone(),
            b"head" => set_u16(table, 50, 1),
            b"hhea" => set_u16(table, 34, 1),
            b"hmtx" => {
                table.truncate(4);
                table.resize(4 + 2 * (glyphs.len() + 1), 0);
            }
            b"maxp" => {
                set_u16(table, 4, glyphs.len() as u16 + 2);
                for limit in [6, 8, 10, 12, 24, 26, 28] {
                    set_u16(table, limit, 32_000);
                }
                set_u16(table, 30, 4);
            }
            _ => {}
        }
    }

    let mut font = source[..12].to_vec();
    let mut data = Vec::new();
    for (tag, table) in &tables {
        font.extend_from_slice(tag);
        for value in [0, 12 + 16 * tables.len() + data.len(), table.len()] {
            font.extend_from_slice(&(value as u32).to_be_bytes());
        }
        data.extend_from_slice(table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    font.extend_from_slice(&data);
    font
}

/// Loads `font` as a Project font and draws `text` with it, failing when that takes too long.
fn render_quickly(font: &[u8], text: &str, font_size: f32) -> Result<RgbaImageBuffer, RenderError> {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) =
        init_project_in_dir(&tmp.path().join("p"), "Hostile", "2026-12-21T10:00:00Z")
            .expect("init project");
    fs::create_dir_all(dir.join("assets")).expect("assets dir");
    fs::write(dir.join("assets/font.ttf"), font).expect("write font");
    project.media.insert(
        "font".to_string(),
        SmartMedia {
            id: "font".to_string(),
            kind: MediaKind::Font,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/font.ttf".to_string(),
            width: 0,
            height: 0,
            size_bytes: font.len() as u64,
            sha256: sha256_bytes(font),
            duration: None,
        },
    );
    let fonts = ProjectFonts::load(&dir, &project);
    assert_eq!(
        fonts.content_hashes().count(),
        1,
        "the font must pass validation"
    );

    let style = TextStyle {
        font_family: font_family_name(font).expect("family name"),
        font_size,
        font_weight: 400,
        color: ColorRgba::from_u8(255, 255, 255, 255),
        alignment: TextAlignment::Left,
        max_width: None,
    };
    let started = Instant::now();
    measure_text(text, "en", &style, &fonts)?;
    let mut renderer = SceneRenderer::new();
    renderer.set_project_fonts(&fonts);
    let result = OffscreenGpu::new()
        .expect("offscreen gpu")
        .render_scene_offscreen(
            &mut renderer,
            &dir,
            &EvaluatedScene {
                time_ticks: 0,
                composition_id: "comp".to_string(),
                page_id: "page".to_string(),
                canvas_width: 256,
                canvas_height: 256,
                output_width: 256,
                output_height: 256,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
                    layer_id: "text".to_string(),
                    text: text.to_string(),
                    language: "en".to_string(),
                    style,
                    transform: Transform2D {
                        x: 128.0,
                        y: 128.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    opacity: 1.0,
                })],
            },
            &ViewportDrawParams::full_target(256, 256, wgpu::TextureFormat::Bgra8Unorm, true),
        );
    assert!(
        started.elapsed() < TIME_LIMIT,
        "`{}` characters took {:?}",
        text.len(),
        started.elapsed()
    );
    result
}

#[test]
fn hinting_programs_in_a_project_font_do_not_run() {
    // 200 rounds of 1,000 no-op pairs, repeated for each of the 2,000 components. Each component
    // stays under the interpreter's own instruction limit.
    let mut program = vec![0xb0, 200]; // PUSHB 200
    program.extend([0x20, 0x21].repeat(1_000)); // DUP, POP
    program.extend([0xb0, 1, 0x61, 0x20]); // PUSHB 1, SUB, DUP
    program.push(0xb8); // PUSHW, back to the first DUP
    program.extend_from_slice(&(-2_008_i16).to_be_bytes());
    program.extend([0x23, 0x78, 0x21]); // SWAP, JROT, POP
    let font = font_with_glyphs(&[composite_glyph(3, 2_000), simple_glyph(4, &program)]);
    let image = render_quickly(&font, "!", 100.0).expect("render hinted glyph");
    assert!(
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] > 127)
    );
}

#[test]
fn a_dense_glyph_is_rasterized_once_however_often_it_repeats() {
    let font = font_with_glyphs(&[simple_glyph(30_000, &[])]);
    let text = ["!".repeat(400).as_str(); 40].join("\n");
    render_quickly(&font, &text, 8.0).expect("render repeated glyph");
}

#[test]
fn many_dense_glyphs_are_refused_instead_of_rasterized() {
    let font = font_with_glyphs(&vec![simple_glyph(30_000, &[]); 94]);
    let text: String =
        ('!'..='~')
            .collect::<Vec<_>>()
            .chunks(3)
            .fold(String::new(), |mut lines, row| {
                lines.extend(row);
                lines.push('\n');
                lines
            });
    let result = render_quickly(&font, &text, 120.0);
    assert!(
        matches!(result, Err(RenderError::TextLayoutExceededLimits { .. })),
        "expected a limit error, got {:?}",
        result.map(|image| image.pixels.len())
    );
}

#[test]
fn text_with_more_characters_than_the_glyph_limit_is_refused_before_shaping() {
    let font = font_with_glyphs(&[simple_glyph(4, &[])]);
    let result = render_quickly(&font, &"!".repeat(MAX_TEXT_GLYPHS + 1), 8.0);
    assert!(
        matches!(&result, Err(RenderError::TextLayoutExceededLimits { reason }) if reason.contains("characters")),
        "{:?}",
        result.map(|image| image.pixels.len())
    );
}
