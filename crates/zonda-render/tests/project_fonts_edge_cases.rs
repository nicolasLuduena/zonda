//! Edge cases for Project fonts: loading limits, files that change on disk, fallback reporting, and
//! damaged fonts that still pass import validation.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, FontFallback, MediaKind,
    MediaStorage, Project, SmartMedia, TextAlignment, TextStyle, Transform2D, font_family_name,
    init_project_in_dir, sha256_bytes,
};
use zonda_render::{
    MAX_PROJECT_FONTS, OffscreenGpu, ProjectFonts, RenderError, RgbaImageBuffer, SceneRenderer,
    ViewportDrawParams, measure_text,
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
    // Trailing bytes are ignored by the format. They keep this font apart from the copies other
    // tests in this process load, which `already_loaded` would find by content.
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

/// A Liberation font under another family name, so the bundled face does not win over it.
fn renamed_liberation(name: &str) -> Vec<u8> {
    let mut bytes = font_bytes(name);
    let utf16 = |text: &str| {
        text.encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<u8>>()
    };
    for (from, to) in [
        (b"Liberation".to_vec(), b"Damagedfon".to_vec()),
        (utf16("Liberation"), utf16("Damagedfon")),
    ] {
        for at in 0..bytes.len() - from.len() {
            if bytes[at..].starts_with(&from) {
                bytes[at..at + to.len()].copy_from_slice(&to);
            }
        }
    }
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
    let rounds: usize = std::env::var("ZONDA_FONT_FUZZ_ROUNDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(120);
    let sources = [
        renamed_liberation("LiberationMono-Regular.ttf"),
        renamed_liberation("LiberationSerif-Bold.ttf"),
        font_bytes("zonda-fixture-slab.otf"),
    ];
    let gpu = OffscreenGpu::new().expect("offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let mut rendered = 0_usize;
    for round in 0..rounds {
        let mut rng = XorShift(0x9e37_79b9_7f4a_7c15 ^ (round as u64 + 1));
        let mut bytes = sources[round % sources.len()].clone();
        damage(&mut bytes, &mut rng);
        let Ok(family) = font_family_name(&bytes) else {
            continue;
        };
        eprintln!("round {round}");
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
