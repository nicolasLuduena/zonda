//! Small, valid Project fonts whose outlines are built to make rasterizing slow must finish quickly
//! or be refused. Fonts that make shaping slow are not covered: shaping has no work limit yet (#193).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    CaptionAnimationMode, ColorRgba, EvaluatedCaptionLayer, EvaluatedLayer, EvaluatedScene,
    EvaluatedTextLayer, MediaKind, MediaStorage, SmartMedia, TextAlignment, TextStyle, Transform2D,
    font_family_name, init_project_in_dir, sha256_bytes,
};
use zonda_render::{
    MAX_TEXT_GLYPHS, OffscreenGpu, ProjectFonts, RenderError, RgbaImageBuffer, SceneRenderer,
    ViewportDrawParams,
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

/// The sfnt tables of a fixture font, by tag.
fn fixture_tables(name: &str) -> BTreeMap<[u8; 4], Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fonts")
        .join(name);
    let source = fs::read(path).expect("read fixture");
    let table_count = usize::from(u16::from_be_bytes([source[4], source[5]]));
    (0..table_count)
        .map(|index| {
            let record = 12 + 16 * index;
            let offset = u32_at(&source, record + 8);
            let length = u32_at(&source, record + 12);
            (
                source[record..record + 4].try_into().expect("table tag"),
                source[offset..offset + length].to_vec(),
            )
        })
        .collect()
}

fn write_font(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let mut font = if tables.contains_key(b"glyf") {
        vec![0, 1, 0, 0]
    } else {
        b"OTTO".to_vec()
    };
    push_u16(&mut font, &[tables.len() as u16, 0, 0, 0]);
    let mut data = Vec::new();
    for (tag, table) in tables {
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

/// Makes characters from `!` on select glyph ids 2 to `count + 1`, each with no advance.
fn map_glyphs(tables: &mut BTreeMap<[u8; 4], Vec<u8>>, count: usize) {
    let mut cmap = Vec::new();
    push_u16(&mut cmap, &[0, 1, 3, 10, 0, 12, 12, 0]);
    for value in [28, 0, 1, 0x21, 0x20 + count as u32, 2] {
        cmap.extend_from_slice(&u32::to_be_bytes(value));
    }
    tables.insert(*b"cmap", cmap);
    set_u16(tables.get_mut(b"hhea").expect("hhea"), 34, 1);
    let hmtx = tables.get_mut(b"hmtx").expect("hmtx");
    hmtx.truncate(4);
    hmtx.resize(4 + 2 * (count + 1), 0);
    set_u16(tables.get_mut(b"maxp").expect("maxp"), 4, count as u16 + 2);
}

/// The block fixture's tables with `glyphs` for the characters from `!` on.
fn glyf_tables(glyphs: &[Vec<u8>]) -> BTreeMap<[u8; 4], Vec<u8>> {
    let mut tables = fixture_tables("zonda-fixture-block.ttf");
    // Glyph ids 0 and 1 stay empty.
    let mut glyf = Vec::new();
    let mut loca = vec![0_u8; 12];
    for glyph in glyphs {
        glyf.extend_from_slice(glyph);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        loca.extend_from_slice(&(glyf.len() as u32).to_be_bytes());
    }
    tables.insert(*b"glyf", glyf);
    tables.insert(*b"loca", loca);
    set_u16(tables.get_mut(b"head").expect("head"), 50, 1);
    map_glyphs(&mut tables, glyphs.len());
    let maxp = tables.get_mut(b"maxp").expect("maxp");
    for limit in [6, 8, 10, 12, 24, 26, 28] {
        set_u16(maxp, limit, 32_000);
    }
    set_u16(maxp, 30, 4);
    tables
}

fn font_with_glyphs(glyphs: &[Vec<u8>]) -> Vec<u8> {
    write_font(&glyf_tables(glyphs))
}

/// Puts `font` in a new Project and loads that Project's fonts.
fn load_font(font: &[u8]) -> (TempDir, PathBuf, ProjectFonts) {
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
    (tmp, dir, fonts)
}

const WHITE: ColorRgba = ColorRgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

const CENTERED: Transform2D = Transform2D {
    x: 128.0,
    y: 128.0,
    scale_x: 1.0,
    scale_y: 1.0,
    rotation_deg: 0.0,
};

fn style(font: &[u8], font_size: f32) -> TextStyle {
    TextStyle {
        font_family: font_family_name(font).expect("family name"),
        font_size,
        font_weight: 400,
        color: WHITE,
        alignment: TextAlignment::Left,
        max_width: None,
    }
}

fn text_layer(font: &[u8], text: &str, font_size: f32) -> EvaluatedLayer {
    EvaluatedLayer::Text(EvaluatedTextLayer {
        layer_id: "text".to_string(),
        text: text.to_string(),
        language: "en".to_string(),
        style: style(font, font_size),
        transform: CENTERED,
        opacity: 1.0,
    })
}

fn caption_layer(font: &[u8], text: &str, font_size: f32) -> EvaluatedLayer {
    EvaluatedLayer::Caption(EvaluatedCaptionLayer {
        track_id: "captions".to_string(),
        active_clip_id: None,
        active_word_index: None,
        full_text: text.to_string(),
        language: "en".to_string(),
        mode: CaptionAnimationMode::Pop,
        font_family: font_family_name(font).expect("family name"),
        font_size,
        alignment: TextAlignment::Left,
        max_width: None,
        base_color: WHITE,
        active_color: WHITE,
        spoken_color: WHITE,
        background_pill: None,
        outline: None,
        shadow: None,
        words: Vec::new(),
        transform: CENTERED,
        opacity: 1.0,
    })
}

/// Loads `font` as a Project font and draws `layer` with it, failing when that takes too long.
fn render_layer_quickly(
    font: &[u8],
    layer: EvaluatedLayer,
) -> Result<RgbaImageBuffer, RenderError> {
    let (_tmp, dir, fonts) = load_font(font);
    let mut renderer = SceneRenderer::new();
    renderer.set_project_fonts(&fonts);
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let started = Instant::now();
    let result = gpu.render_scene_offscreen(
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
            layers: vec![layer],
        },
        &ViewportDrawParams::full_target(256, 256, wgpu::TextureFormat::Bgra8Unorm, true),
    );
    assert!(
        started.elapsed() < TIME_LIMIT,
        "rendering took {:?}",
        started.elapsed()
    );
    result
}

fn render_quickly(font: &[u8], text: &str, font_size: f32) -> Result<RgbaImageBuffer, RenderError> {
    render_layer_quickly(font, text_layer(font, text, font_size))
}

fn has_light_pixel(image: &RgbaImageBuffer) -> bool {
    image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[0] > 127)
}

/// Every printable ASCII character, a few on each line.
fn ascii_lines() -> String {
    ('!'..='~')
        .collect::<Vec<_>>()
        .chunks(3)
        .fold(String::new(), |mut lines, row| {
            lines.extend(row);
            lines.push('\n');
            lines
        })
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
    assert!(has_light_pixel(&image));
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
    assert_limit(render_quickly(&font, &ascii_lines(), 120.0), "outlines");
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

fn cff_index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut index = (items.len() as u16).to_be_bytes().to_vec();
    if items.is_empty() {
        return index;
    }
    index.push(4);
    let mut end = 1_u32;
    index.extend_from_slice(&end.to_be_bytes());
    for item in items {
        end += item.len() as u32;
        index.extend_from_slice(&end.to_be_bytes());
    }
    index.extend(items.iter().flatten());
    index
}

/// A CFF font with these charstrings for the characters from `!` on.
fn cff_font(subroutines: &[Vec<u8>], glyphs: &[Vec<u8>]) -> Vec<u8> {
    font_with_cff(cff_table(&[], subroutines, glyphs), glyphs.len())
}

/// The `CFF ` table of a [`cff_font`], with `entries` at the start of its Top DICT.
fn cff_table(entries: &[u8], subroutines: &[Vec<u8>], glyphs: &[Vec<u8>]) -> Vec<u8> {
    let mut charstrings = vec![vec![14]; 2]; // endchar
    charstrings.extend_from_slice(glyphs);
    let mut cff = vec![1, 0, 4, 4];
    cff.extend(cff_index(&[b"Fixture".to_vec()]));
    let top_dict = |charstrings: u32| {
        let mut dict = entries.to_vec();
        dict.push(29);
        dict.extend_from_slice(&charstrings.to_be_bytes());
        dict.extend([17, 139, 139, 18]); // CharStrings, then an empty Private dict.
        dict
    };
    let subroutines = cff_index(subroutines);
    let start = cff.len() + cff_index(&[top_dict(0)]).len() + 2 + subroutines.len();
    cff.extend(cff_index(&[top_dict(start as u32)]));
    cff.extend(cff_index(&[]));
    cff.extend(subroutines);
    cff.extend(cff_index(&charstrings));
    cff
}

fn font_with_cff(cff: Vec<u8>, glyph_count: usize) -> Vec<u8> {
    let mut tables = fixture_tables("zonda-fixture-slab.otf");
    tables.insert(*b"CFF ", cff);
    map_glyphs(&mut tables, glyph_count);
    write_font(&tables)
}

#[test]
fn outline_programs_that_draw_nothing_still_use_up_the_outline_budget() {
    let call = |index: u8| vec![index.wrapping_sub(107).wrapping_add(139), 29];
    let mut roll = [28, 1, 244, 140, 12, 30].repeat(200); // 500 1 roll
    roll.push(11); // return
    let nested = |index: u8| {
        let mut calls = call(index).repeat(70);
        calls.push(11);
        calls
    };
    let mut glyph = vec![139; 500];
    glyph.extend(call(2));
    glyph.push(14); // endchar
    let font = cff_font(&[roll, nested(0), nested(1)], &vec![glyph; 94]);
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
    let caption = caption_layer(&font, &ascii_lines(), 20.0);
    assert_limit(render_layer_quickly(&font, caption), "outlines");
}

#[test]
fn accented_characters_use_up_the_outline_budget_for_the_tables_they_search() {
    // Draws `A` with `B` as its accent, which reads the whole Top DICT to find both.
    let accented = vec![139, 139, 139 + b'A', 139 + b'B', 14];
    let version = [139, 0].repeat(30_000);
    let mut glyphs = vec![vec![14]; 94]; // endchar
    glyphs[0] = [32, 29].repeat(4_000); // Global subroutine 0, 4,000 times.
    let cff = cff_table(&version, std::slice::from_ref(&accented), &glyphs);
    let font = font_with_cff(cff, glyphs.len());
    assert_limit(render_quickly(&font, "!", 20.0), "outlines");

    // The same work is fine when the tables are small.
    let font = cff_font(&[accented], &glyphs);
    render_quickly(&font, "!", 20.0).expect("render accented characters");
}

#[test]
fn accents_that_are_not_in_the_font_use_up_the_outline_budget() {
    // A format 1 character set runs to the end of the table, so a missing accent reads all of it.
    const CHARSET_LEN: usize = 12_000_000;
    let missing = vec![139, 139, 139 + b'A', 139 + b'B', 14];
    let glyphs = vec![missing; 94];
    let charset_at = |start: usize| {
        let mut entry = vec![29];
        entry.extend_from_slice(&(start as u32).to_be_bytes());
        entry.push(15);
        entry
    };
    let subroutine = vec![11];
    let without_charset = |start| {
        cff_table(
            &charset_at(start),
            std::slice::from_ref(&subroutine),
            &glyphs,
        )
    };
    let start = without_charset(0).len();
    let mut cff = without_charset(start);
    cff.push(1);
    // Every range holds only the last string id.
    cff.extend([0xff, 0xff, 0].repeat(CHARSET_LEN / 3));
    let font = font_with_cff(cff, glyphs.len());
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
}

#[test]
fn composite_glyphs_made_of_empty_glyphs_still_use_up_the_outline_budget() {
    // Glyph 0 is empty, and the scaler puts no limit on how often it is used.
    let mut glyphs = vec![composite_glyph(2 + 94, 2_000); 94];
    glyphs.push(composite_glyph(0, 4_000));
    let font = font_with_glyphs(&glyphs);
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
}

#[test]
fn empty_components_at_the_deepest_level_use_up_the_outline_budget() {
    // Each glyph draws the next one, down to the deepest level the scaler reads. The text is only the
    // first glyph: any other reaches the empty components at a higher level.
    let mut glyphs: Vec<_> = (0..63).map(|level| composite_glyph(level + 3, 1)).collect();
    glyphs.push(composite_glyph(2 + 64, 1_900));
    glyphs.push(composite_glyph(0, 14_000));
    let font = font_with_glyphs(&glyphs);
    assert_limit(render_quickly(&font, "!", 20.0), "outlines");
}

/// An `fvar` table with a weight axis from 100 to 900 whose default is 100.
fn weight_axis() -> Vec<u8> {
    let mut fvar = Vec::new();
    push_u16(&mut fvar, &[1, 0, 16, 2, 1, 20, 0, 8]);
    fvar.extend_from_slice(b"wght");
    push_u16(&mut fvar, &[100, 0, 100, 0, 900, 0, 0, 256]);
    fvar
}

/// The peak of a variation that applies at weight 900, and of one that never applies.
const AT_900: u16 = 0x4000;
const NEVER: u16 = 0xc000;

/// A `gvar` table that varies the last of `glyph_count` mapped glyphs once for each of `peaks`.
///
/// Each variation applies the packed `deltas` to the packed `points`.
fn last_glyph_variations(
    glyph_count: usize,
    peaks: &[u16],
    points: &[u8],
    deltas: &[u8],
) -> Vec<u8> {
    let tuples = peaks.len() as u16;
    let mut variations = Vec::new();
    push_u16(&mut variations, &[0x8000 | tuples, 4 + 6 * tuples]);
    for peak in peaks {
        push_u16(&mut variations, &[deltas.len() as u16, 0x8000, *peak]);
    }
    variations.extend_from_slice(points);
    variations.extend(deltas.repeat(peaks.len()));
    variations.resize(variations.len().next_multiple_of(2), 0);

    let glyph_count = glyph_count as u16 + 2;
    let mut gvar = Vec::new();
    push_u16(&mut gvar, &[1, 0, 1, 0, 0, 0, glyph_count, 1]);
    let data_offset = 20 + 4 * (u32::from(glyph_count) + 1);
    gvar.extend_from_slice(&data_offset.to_be_bytes());
    for glyph in 0..=glyph_count {
        let end = if glyph == glyph_count {
            variations.len() as u32
        } else {
            0
        };
        gvar.extend_from_slice(&end.to_be_bytes());
    }
    gvar.extend(variations);
    gvar
}

#[test]
fn contours_use_up_the_outline_budget_each_time_a_variation_applies() {
    const CONTOURS: u16 = 32_000;
    // Every contour ends at the only point.
    let mut dot = Vec::new();
    push_u16(&mut dot, &[CONTOURS, 0, 0, 10, 10]);
    dot.resize(dot.len() + 2 * usize::from(CONTOURS), 0);
    push_u16(&mut dot, &[0]); // No instructions.
    dot.extend([1, 0, 0, 0, 0]);
    let mut glyphs = vec![composite_glyph(2 + 94, 1); 94];
    glyphs.push(dot);
    let mut tables = glyf_tables(&glyphs);
    tables.insert(*b"fvar", weight_axis());
    // No change for point 0 only, so the scaler looks for the other points of every contour.
    let gvar = last_glyph_variations(glyphs.len(), &[AT_900; 4_000], &[1, 0, 0], &[0x80, 0x80]);
    tables.insert(*b"gvar", gvar);
    let font = write_font(&tables);
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
}

#[test]
fn outline_variations_use_up_the_outline_budget_each_time_they_apply() {
    // Glyph 96 is used 2,000 times by each of the 94 characters. All its points are at the origin.
    let mut glyphs = vec![composite_glyph(2 + 94, 2_000); 94];
    let mut dot = simple_glyph(4, &[]);
    let coordinates = dot.len() - 16;
    dot[coordinates..].fill(0);
    glyphs.push(dot);
    let mut tables = glyf_tables(&glyphs);
    tables.insert(*b"fvar", weight_axis());

    // No change (two runs of zeros) for all 8 points.
    let gvar = last_glyph_variations(glyphs.len(), &[AT_900; 4_000], &[0], &[0x80 | 7; 2]);
    tables.insert(*b"gvar", gvar);

    let font = write_font(&tables);
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
}

#[test]
fn text_in_a_font_made_of_many_varied_components_is_drawn() {
    // Handjet draws every character with about 20 pixels, and varies each pixel about 160 times.
    // Hardly any of those variations apply at one weight. This font has ten times as many, so
    // charging the others in full would refuse it.
    const POINTS: u16 = 200;
    let mut glyphs = vec![composite_glyph(2 + 94, 20); 94];
    glyphs.push(simple_glyph(POINTS, &[]));
    let mut tables = glyf_tables(&glyphs);
    tables.insert(*b"fvar", weight_axis());

    let mut peaks = [NEVER; 1_600];
    peaks[..3].fill(AT_900);
    // One byte for each coordinate of every point, in runs of up to 64.
    let coordinates = vec![1; usize::from(POINTS) + 4];
    let mut deltas = Vec::new();
    for run in coordinates.chunks(64).chain(coordinates.chunks(64)) {
        deltas.push(run.len() as u8 - 1);
        deltas.extend_from_slice(run);
    }
    let gvar = last_glyph_variations(glyphs.len(), &peaks, &[0], &deltas);
    tables.insert(*b"gvar", gvar);

    let font = write_font(&tables);
    let image = render_quickly(&font, &ascii_lines(), 20.0).expect("render varied components");
    assert!(has_light_pixel(&image), "expected the text to be drawn");
}

#[test]
fn charstring_variations_use_up_the_outline_budget_each_time_they_apply() {
    const REGIONS: u16 = 8_000;
    let index = |items: &[Vec<u8>]| {
        let mut index = (items.len() as u32).to_be_bytes().to_vec();
        if !items.is_empty() {
            index.push(4);
            let mut end = 1;
            index.extend_from_slice(&u32::to_be_bytes(end));
            for item in items {
                end += item.len() as u32;
                index.extend_from_slice(&end.to_be_bytes());
            }
            index.extend(items.iter().flatten());
        }
        index
    };
    // Blends no values, which still reads every region.
    let mut blend = [139, 16].repeat(1_000);
    blend.push(11);
    let mut charstrings = vec![Vec::new(); 2];
    charstrings.extend(vec![[32, 29].repeat(50); 94]); // Global subroutine 0, 50 times.

    let store = variation_store(REGIONS);

    let long = |value: usize| {
        let mut operand = vec![29];
        operand.extend_from_slice(&(value as u32).to_be_bytes());
        operand
    };
    let charstrings = index(&charstrings);
    let subroutines = index(&[blend]);
    let top_dict_len = 3 * 5 + 1 + 2 + 1;
    let charstrings_at = 5 + top_dict_len + subroutines.len();
    let font_dicts_at = charstrings_at + charstrings.len();
    let font_dicts = index(&[vec![139, 139, 18]]); // An empty Private DICT.
    let store_at = font_dicts_at + font_dicts.len();

    let mut cff2 = vec![2, 0, 5];
    push_u16(&mut cff2, &[top_dict_len as u16]);
    cff2.extend(long(charstrings_at));
    cff2.push(17);
    cff2.extend(long(font_dicts_at));
    cff2.extend([12, 36]);
    cff2.extend(long(store_at));
    cff2.push(24);
    cff2.extend(subroutines);
    cff2.extend(charstrings);
    cff2.extend(font_dicts);
    push_u16(&mut cff2, &[store.len() as u16]);
    cff2.extend(store);

    let mut tables = fixture_tables("zonda-fixture-slab.otf");
    tables.remove(b"CFF ");
    tables.insert(*b"CFF2", cff2);
    tables.insert(*b"fvar", weight_axis());
    map_glyphs(&mut tables, 94);
    let font = write_font(&tables);
    assert_limit(render_quickly(&font, &ascii_lines(), 20.0), "outlines");
}

/// An item variation store whose one entry names region 0 `regions` times.
fn variation_store(regions: u16) -> Vec<u8> {
    let mut store = Vec::new();
    push_u16(&mut store, &[1, 0, 12, 1, 0, 22]);
    push_u16(&mut store, &[1, 1, 0, 0x4000, 0x4000]);
    push_u16(&mut store, &[0, 0, regions]);
    store.resize(store.len() + 2 * usize::from(regions), 0);
    store
}

#[test]
fn variations_that_slow_down_the_whole_font_are_refused_at_import() {
    let refusal = |tag: &[u8; 4], table: Vec<u8>| {
        let mut tables = fixture_tables("zonda-fixture-block.ttf");
        tables.insert(*b"fvar", weight_axis());
        tables.insert(*tag, table);
        font_family_name(&write_font(&tables))
            .err()
            .map(|err| err.to_string())
    };

    // Version 2: one empty axis map, no index map, then the store.
    let avar = |regions| {
        let mut avar = Vec::new();
        push_u16(&mut avar, &[2, 0, 0, 1, 0, 0, 0, 0, 18]);
        avar.extend(variation_store(regions));
        avar
    };
    let mvar = |regions| {
        let mut mvar = Vec::new();
        push_u16(&mut mvar, &[1, 0, 0, 8, 0, 12]);
        mvar.extend(variation_store(regions));
        mvar
    };
    let fvar = |axes: u16| {
        let mut fvar = weight_axis();
        let axis = fvar[16..].to_vec();
        set_u16(&mut fvar, 8, axes);
        set_u16(&mut fvar, 14, 4 + 4 * axes);
        fvar.extend(axis.repeat(usize::from(axes) - 1));
        fvar
    };
    let kern = |subtables: u16| {
        let mut kern = Vec::new();
        push_u16(&mut kern, &[0, subtables]);
        for _ in 0..subtables {
            push_u16(&mut kern, &[0, 14, 1, 0, 0, 0, 0]);
        }
        kern
    };
    type Table = Box<dyn Fn(u16) -> Vec<u8>>;
    let cases: [(&[u8; 4], Table, u16, u16, &str); 4] = [
        (b"avar", Box::new(avar), 16_384, 16_385, "variation regions"),
        (b"MVAR", Box::new(mvar), 16_384, 16_385, "variation regions"),
        (b"fvar", Box::new(fvar), 64, 65, "variation axes"),
        (b"kern", Box::new(kern), 64, 65, "kerning tables"),
    ];
    for (tag, table, accepted, refused, reason) in cases {
        let name = String::from_utf8_lossy(tag);
        assert_eq!(refusal(tag, table(accepted)), None, "{name}");
        let message = refusal(tag, table(refused)).unwrap_or_default();
        assert!(message.contains(reason), "{name}: {message}");
    }
}

#[test]
fn tables_that_share_data_are_refused_when_loading_would_multiply_it() {
    let font = font_with_glyphs(&[simple_glyph(4, &[])]);
    let shared_from = |tags: &[&[u8; 4]]| {
        let mut font = font.clone();
        let everything = [12, font.len() as u32 - 12]; // Offset and length, without the header.
        for record in (12..12 + 16 * usize::from(font[5])).step_by(16) {
            if tags.iter().any(|tag| font[record..].starts_with(*tag)) {
                font[record + 8..record + 16]
                    .copy_from_slice(&everything.map(u32::to_be_bytes).concat());
            }
        }
        font_family_name(&font).err().map(|err| err.to_string())
    };
    assert_eq!(shared_from(&[]), None);
    let message = shared_from(&[b"OS/2", b"post"]).unwrap_or_default();
    assert!(message.contains("overlap"), "{message}");
}

#[test]
fn a_family_name_with_hidden_or_reordering_characters_is_not_usable() {
    let named = |last: char| {
        let mut tables = fixture_tables("zonda-fixture-block.ttf");
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_be_bytes).collect() };
        let (from, to) = (utf16("Block"), utf16(&format!("Bloc{last}")));
        let name = tables.get_mut(b"name").expect("name");
        for at in 0..=name.len() - from.len() {
            if name[at..].starts_with(&from) {
                name[at..at + to.len()].copy_from_slice(&to);
            }
        }
        // Leaves no other record to fall back to.
        for at in 0..=name.len() - 5 {
            if name[at..].starts_with(b"Block") {
                name[at..at + 5].fill(0);
            }
        }
        font_family_name(&write_font(&tables))
    };
    assert_eq!(named('é').expect("ordinary name"), "Zonda Fixture Blocé");
    // Persian names use the zero-width non-joiner.
    assert!(named('\u{200C}').is_ok());
    for hidden in [
        '\u{202E}', '\u{2066}', '\u{200B}', '\u{FEFF}', '\u{00AD}', '\u{3164}', '\u{115F}',
        '\u{FE0F}',
    ] {
        assert!(named(hidden).is_err(), "U+{:04X}", u32::from(hidden));
    }
}

/// Checks that `result` was refused by the limit whose message mentions `limit`.
#[track_caller]
fn assert_limit(result: Result<RgbaImageBuffer, RenderError>, limit: &str) {
    assert!(
        matches!(&result, Err(RenderError::TextLayoutExceededLimits { reason }) if reason.contains(limit)),
        "expected a limit error, got {:?}",
        result.map(|image| image.pixels.len())
    );
}
