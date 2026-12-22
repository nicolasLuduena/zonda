//! Edge cases for Project fonts: loading limits, files that change on disk, fallback reporting, and
//! damaged fonts that still pass import validation.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, FontFallback, FontUsage,
    ImportedFont, MediaKind, MediaStorage, Project, SmartMedia, TextAlignment, TextStyle,
    Transform2D, font_family_name, init_project_in_dir, sha256_bytes,
};
use zonda_render::{
    MAX_PROJECT_FONTS, OffscreenGpu, ProjectFonts, RenderError, RgbaImageBuffer, SceneRenderer,
    ViewportDrawParams, imported_font, measure_text,
};

const BLOCK: &str = "Zonda Fixture Block";

fn font_bytes(name: &str) -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let bundled = root.join("fonts").join(name);
    let fixture = root.join("../../tests/fixtures/fonts").join(name);
    fs::read(if bundled.exists() { bundled } else { fixture }).expect("read font")
}

fn new_project(tmp: &TempDir) -> (PathBuf, Project) {
    init_project_in_dir(&tmp.path().join("fonts"), "Fonts", "2026-12-21T10:00:00Z")
        .expect("init project")
}

fn add_font(dir: &Path, project: &mut Project, id: &str, bytes: &[u8]) {
    let asset_path = format!("assets/{id}.ttf");
    fs::create_dir_all(dir.join("assets")).expect("assets dir");
    fs::write(dir.join(&asset_path), bytes).expect("write font asset");
    project.media.insert(
        id.to_string(),
        SmartMedia {
            id: id.to_string(),
            kind: MediaKind::Font,
            storage: MediaStorage::CopiedAsset,
            asset_path,
            width: 0,
            height: 0,
            size_bytes: bytes.len() as u64,
            sha256: sha256_bytes(bytes),
            duration: None,
        },
    );
}

fn style(font_family: &str) -> TextStyle {
    TextStyle {
        font_family: font_family.to_string(),
        font_size: 48.0,
        font_weight: 400,
        color: ColorRgba::from_u8(255, 255, 255, 255),
        alignment: TextAlignment::Left,
        max_width: None,
    }
}

fn fallback_of(text: &str, font_family: &str, fonts: &ProjectFonts) -> Option<FontFallback> {
    measure_text(text, "en", &style(font_family), fonts)
        .expect("measure")
        .font_fallback
}

fn scene(text: &str, font_family: &str) -> EvaluatedScene {
    EvaluatedScene {
        time_ticks: 0,
        composition_id: "comp".to_string(),
        page_id: "page".to_string(),
        canvas_width: 480,
        canvas_height: 96,
        output_width: 480,
        output_height: 96,
        background: ColorRgba::from_u8(0, 0, 0, 255),
        layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
            layer_id: "text".to_string(),
            text: text.to_string(),
            language: "en".to_string(),
            style: style(font_family),
            transform: Transform2D {
                x: 240.0,
                y: 48.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        })],
    }
}

fn render(
    gpu: &OffscreenGpu,
    renderer: &mut SceneRenderer,
    dir: &Path,
    scene: &EvaluatedScene,
) -> Result<RgbaImageBuffer, RenderError> {
    gpu.render_scene_offscreen(
        renderer,
        dir,
        scene,
        &ViewportDrawParams::full_target(480, 96, wgpu::TextureFormat::Bgra8Unorm, true),
    )
}

#[test]
fn only_a_loaded_project_font_resolves_by_name() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let missing = Some(FontFallback {
        requested: BLOCK.to_string(),
        resolved: "Liberation Sans".to_string(),
    });
    assert_eq!(fallback_of("Hi", BLOCK, &ProjectFonts::default()), missing);

    add_font(
        &dir,
        &mut project,
        "block",
        &font_bytes("zonda-fixture-block.ttf"),
    );
    let fonts = ProjectFonts::load(&dir, &project);
    assert_eq!(fallback_of("Hi", BLOCK, &fonts), None);
    assert_eq!(ProjectFonts::already_loaded(&project), fonts);

    // The fixture only maps ASCII, so other letters are drawn by the fallback face.
    assert_eq!(fallback_of("Ñandú", BLOCK, &fonts), missing);
}

#[test]
fn a_font_that_changes_or_disappears_on_disk_is_no_longer_used() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    // Trailing bytes are ignored by the format. They keep this font record apart from those of other
    // tests in this process, because `already_loaded` tells Projects apart by their records.
    let imported = [font_bytes("zonda-fixture-block.ttf"), b"changes".to_vec()].concat();
    let swapped = [
        font_bytes("zonda-fixture-block-alt.ttf"),
        b"changes".to_vec(),
    ]
    .concat();
    assert_eq!(imported.len(), swapped.len());
    add_font(&dir, &mut project, "block", &imported);
    let asset = dir.join("assets/block.ttf");
    let original = ProjectFonts::load(&dir, &project);
    assert_eq!(original.content_hashes().count(), 1);

    // Same length and a valid font, but not the bytes that were imported.
    fs::write(&asset, swapped).expect("swap font");
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        0,
        "bytes that differ from the import record must not render under its name"
    );

    fs::write(&asset, imported).expect("restore font");
    assert_eq!(ProjectFonts::load(&dir, &project), original);

    fs::remove_file(&asset).expect("remove font");
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        0
    );
    assert_eq!(
        ProjectFonts::already_loaded(&project)
            .content_hashes()
            .count(),
        0,
        "measurement must follow what can be rendered"
    );
}

#[test]
fn a_project_loads_a_bounded_number_of_fonts() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let base = font_bytes("zonda-fixture-block.ttf");
    for index in 0..=MAX_PROJECT_FONTS {
        // Trailing bytes make each file distinct and are ignored by the font format.
        let mut bytes = base.clone();
        bytes.extend_from_slice(&(index as u32).to_be_bytes());
        add_font(&dir, &mut project, &format!("font-{index:03}"), &bytes);
    }
    let fonts = ProjectFonts::load(&dir, &project);
    assert_eq!(fonts.content_hashes().count(), MAX_PROJECT_FONTS);
}

#[test]
fn unusable_font_records_count_against_the_project_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let font = [font_bytes("zonda-fixture-block.ttf"), b"limit".to_vec()].concat();
    for index in 0..MAX_PROJECT_FONTS {
        let id = format!("broken-{index:03}");
        add_font(
            &dir,
            &mut project,
            &id,
            format!("not a font {index}").as_bytes(),
        );
    }
    add_font(&dir, &mut project, "usable", &font);
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        0
    );

    project.media.remove("broken-000");
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        1
    );
}

#[test]
fn a_corrected_record_is_loaded_without_touching_the_file() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    add_font(
        &dir,
        &mut project,
        "block",
        &font_bytes("zonda-fixture-block.ttf"),
    );
    let correct = project.media.clone();
    project.media.get_mut("block").expect("record").size_bytes += 1;
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        0
    );

    project.media = correct;
    assert_eq!(
        ProjectFonts::load(&dir, &project).content_hashes().count(),
        1
    );
}

#[test]
fn a_font_is_selected_by_the_name_reported_at_import_even_when_css_reads_it_otherwise() {
    let tmp = TempDir::new().expect("tempdir");
    for name in [
        "Zonda, Fixture Bloc",
        "\"Zonda Fixture Bl\"",
        "fantasy",
        "Math",
        "Serif",
    ] {
        let (dir, mut project) = init_project_in_dir(
            &tmp.path().join(sha256_bytes(name.as_bytes())),
            "Names",
            "2026-12-21T10:00:00Z",
        )
        .expect("init project");
        // Pads with spaces, which the importer trims.
        let font = renamed(
            &font_bytes("zonda-fixture-block.ttf"),
            BLOCK,
            &format!("{name:<width$}", width = BLOCK.len()),
        );
        assert_eq!(font_family_name(&font).expect("renamed font"), name);
        add_font(&dir, &mut project, "named", &font);
        let measured = measure_text(
            "ii",
            "en",
            &style(name),
            &ProjectFonts::load(&dir, &project),
        )
        .expect("measure");
        assert_eq!(measured.font_fallback, None, "`{name}`");
        // Every fixture glyph is 1 em wide.
        assert!(
            (measured.size[0] - 96.0).abs() <= 1.0,
            "`{name}`: {:?}",
            measured.size
        );
    }
}

#[test]
fn switching_project_fonts_redraws_text_with_the_new_face() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    add_font(
        &dir,
        &mut project,
        "block",
        &font_bytes("zonda-fixture-block.ttf"),
    );
    let fonts = ProjectFonts::load(&dir, &project);
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let scene = scene("Hi", BLOCK);

    let fallback = render(&gpu, &mut renderer, &dir, &scene).expect("render fallback");
    assert!(renderer.set_project_fonts(&fonts));
    assert!(
        !renderer.set_project_fonts(&fonts.clone()),
        "same fonts keep the caches"
    );
    let with_font = render(&gpu, &mut renderer, &dir, &scene).expect("render Project font");
    assert!(with_font.pixels != fallback.pixels);

    assert!(renderer.set_project_fonts(&ProjectFonts::default()));
    let without_font = render(&gpu, &mut renderer, &dir, &scene).expect("render without font");
    assert!(without_font.pixels == fallback.pixels);
}

/// Small deterministic generator, so a failure is reproducible from its round number.
struct XorShift(u64);

impl XorShift {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }
}

/// Replaces a family name with another of the same length in every name record.
fn renamed(font: &[u8], from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut bytes = font.to_vec();
    let utf16 = |text: &str| {
        text.encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<u8>>()
    };
    for (from, to) in [
        (from.as_bytes().to_vec(), to.as_bytes().to_vec()),
        (utf16(from), utf16(to)),
    ] {
        for at in 0..bytes.len() - from.len() {
            if bytes[at..].starts_with(&from) {
                bytes[at..at + to.len()].copy_from_slice(&to);
            }
        }
    }
    bytes
}

/// A Liberation font under another family name, so the bundled face does not win over it.
fn renamed_liberation(file: &str) -> Vec<u8> {
    let bytes = renamed(&font_bytes(file), "Liberation", "Damagedfon");
    let family = font_family_name(&bytes).expect("renamed font is valid");
    assert!(family.starts_with("Damagedfon"), "{family}");
    bytes
}

/// Damages a few bytes inside tables that shaping and rasterization read.
fn damage(bytes: &mut [u8], rng: &mut XorShift) {
    let table_count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    for _ in 0..=rng.below(4) {
        let record = 12 + 16 * rng.below(table_count);
        let field = |at: usize| {
            u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
        };
        let (offset, length) = (field(record + 8), field(record + 12));
        if length == 0 {
            continue;
        }
        // Headers hold the counts and offsets, so aim at them half of the time.
        let span = if rng.below(2) == 0 {
            length.min(64)
        } else {
            length
        };
        let at = offset + rng.below(span);
        bytes[at] = [0x00, 0xff, 0x7f, 0x80, rng.below(256) as u8][rng.below(5)];
    }
}

#[test]
fn damaged_fonts_that_pass_validation_never_panic_while_shaping_or_rendering() {
    let sources = [
        renamed_liberation("LiberationMono-Regular.ttf"),
        renamed_liberation("LiberationSerif-Bold.ttf"),
        font_bytes("zonda-fixture-slab.otf"),
    ];
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let mut rendered = 0_usize;
    for round in 0..120_usize {
        let mut rng = XorShift(0x9e37_79b9_7f4a_7c15 ^ (round as u64 + 1));
        let mut bytes = sources[round % sources.len()].clone();
        damage(&mut bytes, &mut rng);
        let Ok(family) = font_family_name(&bytes) else {
            continue;
        };
        let tmp = TempDir::new().expect("tempdir");
        let (dir, mut project) = new_project(&tmp);
        add_font(&dir, &mut project, "damaged", &bytes);
        renderer.set_project_fonts(&ProjectFonts::load(&dir, &project));
        // An error is fine; a panic or a hang is not.
        if render(
            &gpu,
            &mut renderer,
            &dir,
            &scene("AVATAR ffi Té 1l|", &family),
        )
        .is_ok()
        {
            rendered += 1;
        }
    }
    assert!(rendered > 0, "no damaged font reached the renderer");
}

/// Sets the weight, and marks the font as italic or upright.
fn restyled(font: &[u8], weight: u16, is_italic: bool) -> Vec<u8> {
    let mut bytes = font.to_vec();
    let table_count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    let os2 = (0..table_count)
        .map(|index| 12 + 16 * index)
        .find(|record| bytes[*record..].starts_with(b"OS/2"))
        .expect("OS/2 table");
    let offset = u32::from_be_bytes(bytes[os2 + 8..os2 + 12].try_into().expect("offset")) as usize;
    bytes[offset + 4..offset + 6].copy_from_slice(&weight.to_be_bytes());
    let selection: u16 = if is_italic { 0x01 } else { 0x40 };
    bytes[offset + 62..offset + 64].copy_from_slice(&selection.to_be_bytes());
    bytes
}

fn usage_of(dir: &Path, project: &Project, id: &str) -> ImportedFont {
    imported_font(dir, project, &project.media[id]).expect("a font")
}

#[test]
fn an_imported_font_that_another_one_hides_is_reported() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let alt = font_bytes("zonda-fixture-block-alt.ttf");
    for (id, font) in [
        ("a-regular", font_bytes("zonda-fixture-block.ttf")),
        ("b-duplicate", restyled(&alt, 400, false)),
        ("c-bold", restyled(&alt, 700, false)),
        ("d-italic", restyled(&alt, 400, true)),
    ] {
        add_font(&dir, &mut project, id, &font);
    }
    for (id, usage) in [
        ("a-regular", FontUsage::Used),
        ("b-duplicate", FontUsage::Shadowed),
        ("c-bold", FontUsage::Used),
        ("d-italic", FontUsage::Shadowed),
    ] {
        let font = usage_of(&dir, &project, id);
        assert_eq!(
            (font.family_name.as_str(), font.usage),
            (BLOCK, usage),
            "{id}"
        );
    }

    project.media.remove("a-regular");
    let duplicate = usage_of(&dir, &project, "b-duplicate");
    assert_eq!(duplicate.usage, FontUsage::Used, "nothing hides it now");
}

#[test]
fn an_import_that_takes_over_from_an_older_font_is_reported() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let alt = font_bytes("zonda-fixture-block-alt.ttf");
    let mut import = |id: &str, font: &[u8]| {
        add_font(&dir, &mut project, id, font);
        usage_of(&dir, &project, id)
    };
    let older = import("z-older", &font_bytes("zonda-fixture-block.ttf"));
    assert_eq!((older.usage, older.replaces), (FontUsage::Used, vec![]));
    let replaced = vec!["z-older".to_string()];
    // Bold text was drawn with the only font there was.
    let bold = import("b-bold", &restyled(&alt, 700, false));
    assert_eq!(
        (bold.usage, bold.replaces),
        (FontUsage::Used, replaced.clone())
    );
    let newer = import("a-newer", &restyled(&alt, 400, false));
    assert_eq!((newer.usage, newer.replaces), (FontUsage::Used, replaced));
    let hidden = [restyled(&alt, 700, false), b"hidden".to_vec()].concat();
    let hidden = import("c-hidden", &hidden);
    assert_eq!(
        (hidden.usage, hidden.replaces),
        (FontUsage::Shadowed, vec![])
    );
}

#[test]
fn a_regular_font_imported_after_its_bold_takes_over_regular_text() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let regular = font_bytes("zonda-fixture-block.ttf");
    add_font(&dir, &mut project, "bold", &restyled(&regular, 700, false));
    add_font(&dir, &mut project, "regular", &regular);
    let imported = usage_of(&dir, &project, "regular");
    assert_eq!(imported.replaces, ["bold"]);

    // A family of its own changes no text.
    add_font(
        &dir,
        &mut project,
        "slab",
        &font_bytes("zonda-fixture-slab.otf"),
    );
    assert!(usage_of(&dir, &project, "slab").replaces.is_empty());
}

#[test]
fn text_is_measured_with_the_font_it_is_drawn_with_when_a_duplicate_is_missing() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let twice = [font_bytes("zonda-fixture-block.ttf"), b"twice".to_vec()].concat();
    let other = [font_bytes("zonda-fixture-block-alt.ttf"), b"other".to_vec()].concat();
    for (id, font) in [("a", &twice), ("b", &other), ("c", &twice)] {
        add_font(&dir, &mut project, id, font);
    }
    fs::remove_file(dir.join("assets/a.ttf")).expect("remove font");

    let drawn = ProjectFonts::load(&dir, &project);
    let expected = [sha256_bytes(&other), sha256_bytes(&twice)];
    assert!(drawn.content_hashes().eq(&expected));
    assert_eq!(ProjectFonts::already_loaded(&project), drawn);
}

#[test]
fn a_font_missing_from_one_project_is_not_measured_with_the_copy_in_another() {
    let tmp = TempDir::new().expect("tempdir");
    let font = [font_bytes("zonda-fixture-block.ttf"), b"shared".to_vec()].concat();
    let open = |name: &str| {
        let (dir, mut project) =
            init_project_in_dir(&tmp.path().join(name), name, "2026-12-21T10:00:00Z")
                .expect("init project");
        add_font(&dir, &mut project, name, &font);
        (dir, project)
    };
    let (complete_dir, complete) = open("complete");
    let (broken_dir, broken) = open("broken");
    fs::remove_file(broken_dir.join("assets/broken.ttf")).expect("remove font");

    for _ in 0..2 {
        for (dir, project, usable) in [(&complete_dir, &complete, 1), (&broken_dir, &broken, 0)] {
            let drawn = ProjectFonts::load(dir, project);
            assert_eq!(drawn.content_hashes().count(), usable);
            assert_eq!(ProjectFonts::already_loaded(project), drawn);
        }
    }
    let measured = ProjectFonts::already_loaded(&complete);
    assert_eq!(measured.content_hashes().count(), 1, "each keeps its own");
}

#[test]
fn a_font_named_like_a_bundled_family_is_used_only_at_weights_the_bundle_lacks() {
    let tmp = TempDir::new().expect("tempdir");
    let mono = renamed(
        &font_bytes("zonda-fixture-block.ttf"),
        BLOCK,
        &format!("{:<width$}", "Liberation Mono", width = BLOCK.len()),
    );
    for (weight, usage) in [
        (400, FontUsage::Shadowed),
        (500, FontUsage::Used),
        (700, FontUsage::Shadowed),
        (900, FontUsage::Used),
    ] {
        let (dir, mut project) = init_project_in_dir(
            &tmp.path().join(weight.to_string()),
            "Mono",
            "2026-12-21T10:00:00Z",
        )
        .expect("init project");
        add_font(&dir, &mut project, "mono", &restyled(&mono, weight, false));
        assert_eq!(usage_of(&dir, &project, "mono").usage, usage, "{weight}");

        // The report agrees with what text measures as. Fixture glyphs are 1 em wide, Liberation
        // Mono's are 0.6 em.
        let style = TextStyle {
            font_weight: weight,
            ..style("Liberation Mono")
        };
        let fonts = ProjectFonts::load(&dir, &project);
        let [width, _] = measure_text("ii", "en", &style, &fonts)
            .expect("measure")
            .size;
        assert_eq!(width > 90.0, usage == FontUsage::Used, "{weight}: {width}");
    }
}

#[test]
fn a_font_over_the_project_limit_is_reported() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, mut project) = new_project(&tmp);
    let base = font_bytes("zonda-fixture-block.ttf");
    for index in 0..=MAX_PROJECT_FONTS {
        let bytes = [base.clone(), format!("limit {index}").into_bytes()].concat();
        add_font(&dir, &mut project, &format!("font-{index:03}"), &bytes);
    }
    let last = usage_of(&dir, &project, &format!("font-{MAX_PROJECT_FONTS:03}"));
    assert_eq!(last.usage, FontUsage::NotLoaded);
    assert_eq!(last.family_name, BLOCK);
}
