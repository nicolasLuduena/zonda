//! Shaped line breaks for the `text` operation.
//!
//! `zonda-render` exposes shaped sizes, counts and glyphs through `SceneRenderer::shape_text_layer`
//! and `shape_caption_layer`, but not the byte range each line breaks at. The frozen text engine is
//! private, so this module builds the same Parley layout with the same bundled faces, project
//! fonts and style properties, and reads `Line::text_range()` from it. It is checked against the
//! public metrics for `line_count` by the server and the driver.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use parley::fontique::{
    Blob, Collection, CollectionOptions, FamilyId, FontInfoOverride, GenericFamily, Language,
    Script,
};
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontWeight, Layout,
    LayoutContext, StyleProperty,
};
use read_fonts::FontRef;
use read_fonts::types::Tag;
use zonda_doc::{
    EvaluatedCaptionLayer, EvaluatedTextLayer, LOADED_FONT_TABLES, MAX_FONT_SIZE, MIN_FONT_SIZE,
    MediaKind, Project, TextStyle, font_family_name, read_font_file, resolve_smart_media_path,
    sha256_bytes, validate_bcp47_language_tag,
};
use zonda_render::MAX_TEXT_GLYPHS;

const MAX_PROJECT_FONTS: usize = 64;
const MAX_PROJECT_FONT_BYTES: u64 = 128 * 1024 * 1024;

const BUNDLED_SANS: [&[u8]; 2] = [
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationSans-Regular.ttf"),
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationSans-Bold.ttf"),
];
const BUNDLED_SERIF: [&[u8]; 2] = [
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationSerif-Regular.ttf"),
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationSerif-Bold.ttf"),
];
const BUNDLED_MONO: [&[u8]; 2] = [
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationMono-Regular.ttf"),
    include_bytes!("../../../../crates/zonda-render/fonts/LiberationMono-Bold.ttf"),
];

struct Face {
    family: FamilyId,
    is_bundled: bool,
}

pub struct LineLayout {
    pub line_breaks: Vec<usize>,
    pub lines: Vec<String>,
}

struct LineEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<[u8; 4]>,
    faces: Vec<Face>,
}

impl LineEngine {
    fn new(project_dir: &Path, project: &Project) -> Self {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let mut faces = Vec::new();
        let sans = register_bundled(&mut collection, &mut faces, &BUNDLED_SANS);
        let serif = register_bundled(&mut collection, &mut faces, &BUNDLED_SERIF);
        let mono = register_bundled(&mut collection, &mut faces, &BUNDLED_MONO);
        for (generics, families) in [
            (
                [
                    GenericFamily::SansSerif,
                    GenericFamily::SystemUi,
                    GenericFamily::UiSansSerif,
                ]
                .as_slice(),
                &sans,
            ),
            (&[GenericFamily::Serif, GenericFamily::UiSerif], &serif),
            (
                &[GenericFamily::Monospace, GenericFamily::UiMonospace],
                &mono,
            ),
        ] {
            for generic in generics {
                collection.set_generic_families(*generic, families.iter().copied());
            }
        }
        let _ = collection.set_fallbacks(Script::from_bytes(*b"Latn"), sans.iter().copied());

        for (family_name, data) in load_project_fonts(project_dir, project) {
            let blob = Blob::new(Arc::new(data));
            let name = FontInfoOverride {
                family_name: Some(&family_name),
                ..FontInfoOverride::default()
            };
            for (family, _) in collection.register_fonts(blob, Some(name)) {
                faces.push(Face {
                    family,
                    is_bundled: false,
                });
            }
        }

        Self {
            font_cx: FontContext {
                collection,
                source_cache: Default::default(),
            },
            layout_cx: LayoutContext::new(),
            faces,
        }
    }

    fn resolve_family(&mut self, font_family: &str) -> FontFamilyName<'static> {
        let name = font_family.trim();
        let id = self.font_cx.collection.family_id(name);
        let is_project_family = self
            .faces
            .iter()
            .any(|face| !face.is_bundled && Some(face.family) == id);
        if is_project_family {
            return FontFamilyName::Named(Cow::Owned(name.to_string()));
        }
        FontFamilyName::parse(name).map_or_else(
            || FontFamilyName::Named(Cow::Owned(name.to_string())),
            FontFamilyName::into_owned,
        )
    }

    fn font_family_stack(&mut self, text: &str, font_family: &str) -> Vec<FontFamilyName<'static>> {
        let mut families = vec![self.resolve_family(font_family)];
        let fallback = FontFamilyName::Generic(GenericFamily::SansSerif);
        if !families.contains(&fallback) {
            families.push(fallback);
        }
        let collection = &mut self.font_cx.collection;
        let uses_project_font = families.iter().any(|family| {
            let ids = family_ids(collection, family);
            self.faces
                .iter()
                .any(|face| !face.is_bundled && ids.contains(&face.family))
        });
        let _ = uses_project_font && text.chars().nth(MAX_TEXT_GLYPHS).is_some();
        families
    }

    fn layout_text(
        &mut self,
        text: &str,
        language: &str,
        style: &TextStyle,
    ) -> Result<(Layout<[u8; 4]>, usize), String> {
        validate_bcp47_language_tag(language).map_err(|e| e.to_string())?;
        let (_canonical, shaping_locale) = resolve_bcp47_tag(language);
        let families = self.font_family_stack(text, &style.font_family);
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(style.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
            style.font_weight,
        ))));
        builder.push_default(StyleProperty::Locale(shaping_locale));
        builder.push_default(StyleProperty::Brush([255, 255, 255, 255]));
        let layout = builder.build(text);
        finish_layout(layout, style.max_width, style.alignment, text)
    }

    fn layout_caption(
        &mut self,
        layer: &EvaluatedCaptionLayer,
    ) -> Result<(Layout<[u8; 4]>, usize), String> {
        validate_bcp47_language_tag(&layer.language).map_err(|e| e.to_string())?;
        let (_canonical, shaping_locale) = resolve_bcp47_tag(&layer.language);
        let families = self.font_family_stack(&layer.full_text, &layer.font_family);
        let default_weight = layer.words.first().map_or(700, |w| w.font_weight);
        let mut builder =
            self.layout_cx
                .ranged_builder(&mut self.font_cx, &layer.full_text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(layer.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
            default_weight,
        ))));
        builder.push_default(StyleProperty::Locale(shaping_locale));
        builder.push_default(StyleProperty::Brush(u32::MAX.to_le_bytes()));
        for (idx, word) in layer.words.iter().enumerate() {
            let word_size = (layer.font_size * word.scale).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            let range = word.byte_start..word.byte_end;
            builder.push(StyleProperty::FontSize(word_size), range.clone());
            builder.push(
                StyleProperty::FontWeight(FontWeight::new(f32::from(word.font_weight))),
                range.clone(),
            );
            builder.push(StyleProperty::Brush((idx as u32).to_le_bytes()), range);
        }
        let layout = builder.build(&layer.full_text);
        finish_layout(layout, layer.max_width, layer.alignment, &layer.full_text)
    }
}

fn register_bundled(
    collection: &mut Collection,
    faces: &mut Vec<Face>,
    files: &[&'static [u8]],
) -> Vec<FamilyId> {
    let mut families = Vec::new();
    for &font_bytes in files {
        let blob = Blob::new(Arc::new(font_bytes));
        for (family, _) in collection.register_fonts(blob, None) {
            faces.push(Face {
                family,
                is_bundled: true,
            });
            if !families.contains(&family) {
                families.push(family);
            }
        }
    }
    families
}

fn family_ids(collection: &mut Collection, family: &FontFamilyName<'_>) -> Vec<FamilyId> {
    match family {
        FontFamilyName::Named(name) => collection.family_id(name).into_iter().collect(),
        FontFamilyName::Generic(generic) => collection.generic_families(*generic).collect(),
    }
}

fn map_alignment(alignment: zonda_doc::TextAlignment) -> Alignment {
    match alignment {
        zonda_doc::TextAlignment::Start => Alignment::Start,
        zonda_doc::TextAlignment::Center => Alignment::Center,
        zonda_doc::TextAlignment::End => Alignment::End,
        zonda_doc::TextAlignment::Left => Alignment::Left,
        zonda_doc::TextAlignment::Right => Alignment::Right,
    }
}

fn finish_layout(
    mut layout: Layout<[u8; 4]>,
    max_width: Option<f32>,
    alignment: zonda_doc::TextAlignment,
    _text: &str,
) -> Result<(Layout<[u8; 4]>, usize), String> {
    layout.break_all_lines(max_width);
    layout.align(map_alignment(alignment), AlignmentOptions::default());
    let mut line_count = 0usize;
    for _line in layout.lines() {
        line_count += 1;
    }
    Ok((layout, line_count))
}

fn trim_line_break(text: &str) -> &str {
    text.trim_end_matches(|c: char| {
        matches!(
            c,
            '\r' | '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
    })
}

pub fn text_line_layout(
    project_dir: &Path,
    project: &Project,
    layer: &EvaluatedTextLayer,
) -> Result<LineLayout, String> {
    let mut engine = LineEngine::new(project_dir, project);
    let (layout, _) = engine.layout_text(&layer.text, &layer.language, &layer.style)?;
    Ok(read_lines(&layout, &layer.text))
}

pub fn caption_line_layout(
    project_dir: &Path,
    project: &Project,
    layer: &EvaluatedCaptionLayer,
) -> Result<LineLayout, String> {
    let mut engine = LineEngine::new(project_dir, project);
    let (layout, _) = engine.layout_caption(layer)?;
    Ok(read_lines(&layout, &layer.full_text))
}

fn read_lines(layout: &Layout<[u8; 4]>, text: &str) -> LineLayout {
    let mut line_breaks = Vec::new();
    let mut lines = Vec::new();
    for line in layout.lines() {
        let range = line.text_range();
        line_breaks.push(range.start);
        lines.push(trim_line_break(text.get(range).unwrap_or("")).to_string());
    }
    LineLayout { line_breaks, lines }
}

fn load_project_fonts(project_dir: &Path, project: &Project) -> Vec<(String, Vec<u8>)> {
    let mut fonts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen_sha = Vec::new();
    let mut attempts = 0usize;
    let mut remaining_bytes = MAX_PROJECT_FONT_BYTES;
    for media in project.media.values().filter(|m| m.kind == MediaKind::Font) {
        if attempts >= MAX_PROJECT_FONTS {
            break;
        }
        if media.size_bytes > remaining_bytes || seen_sha.contains(&media.sha256) {
            continue;
        }
        attempts += 1;
        remaining_bytes = remaining_bytes.saturating_sub(media.size_bytes);
        let Ok(path) = resolve_smart_media_path(project_dir, media) else {
            continue;
        };
        let Ok(bytes) = read_font_file(&path, Some(media.size_bytes)) else {
            continue;
        };
        if sha256_bytes(&bytes) != media.sha256 {
            continue;
        }
        let Ok(family) = font_family_name(&bytes) else {
            continue;
        };
        let Ok(data) = loaded_tables(&bytes) else {
            continue;
        };
        seen_sha.push(media.sha256.clone());
        fonts.push((family, data));
    }
    fonts
}

fn loaded_tables(bytes: &[u8]) -> Result<Vec<u8>, String> {
    const HEADER_LEN: usize = 12;
    const RECORD_LEN: usize = 16;

    let font = FontRef::new(bytes).map_err(|e| format!("bad font: {e}"))?;
    let mut tables: Vec<(&[u8; 4], &[u8])> = LOADED_FONT_TABLES
        .into_iter()
        .filter_map(|tag| Some((tag, font.table_data(Tag::new(tag))?.as_bytes())))
        .collect();
    tables.push((b"mort", &[]));
    tables.sort_unstable_by_key(|(tag, _)| **tag);

    let mut out = Vec::with_capacity(bytes.len());
    out.extend(bytes.iter().take(4));
    out.extend((tables.len() as u16).to_be_bytes());
    out.resize(HEADER_LEN, 0);
    let mut offset = HEADER_LEN + RECORD_LEN * tables.len();
    for (tag, table) in &tables {
        out.extend_from_slice(*tag);
        for value in [0, offset, table.len()] {
            out.extend((value as u32).to_be_bytes());
        }
        offset += table.len().next_multiple_of(4);
    }
    for (_, table) in &tables {
        out.extend_from_slice(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Ok(out)
}

/// Canonicalizes a validated BCP-47 tag and adapts it to Parley's language type.
fn resolve_bcp47_tag(tag: &str) -> (String, Option<Language>) {
    let mut subtags = tag.split('-').peekable();
    let raw_primary = subtags.next().unwrap_or("und");
    if raw_primary.eq_ignore_ascii_case("x") {
        let mut parts = vec!["x".to_string()];
        for s in subtags {
            parts.push(s.to_ascii_lowercase());
        }
        return (parts.join("-"), None);
    }
    let primary = raw_primary.to_ascii_lowercase();
    let mut parts = vec![primary.clone()];
    let mut first_extlang: Option<String> = None;
    if (2..=3).contains(&primary.len()) {
        let mut ext_count = 0u8;
        while ext_count < 3 {
            let Some(&next) = subtags.peek() else { break };
            if next.len() == 3 && next.bytes().all(|b| b.is_ascii_alphabetic()) {
                let lower = next.to_ascii_lowercase();
                if first_extlang.is_none() {
                    first_extlang = Some(lower.clone());
                }
                parts.push(lower);
                let _ = subtags.next();
                ext_count += 1;
            } else {
                break;
            }
        }
    }
    let mut script: Option<String> = None;
    let mut region: Option<String> = None;
    if let Some(&next) = subtags.peek()
        && next.len() == 4
        && next.bytes().all(|b| b.is_ascii_alphabetic())
    {
        let mut chars = next.chars();
        let title = match chars.next() {
            Some(first) => {
                let mut s = String::with_capacity(4);
                s.push(first.to_ascii_uppercase());
                for c in chars {
                    s.push(c.to_ascii_lowercase());
                }
                s
            }
            None => String::new(),
        };
        parts.push(title.clone());
        script = Some(title);
        let _ = subtags.next();
    }
    if let Some(&next) = subtags.peek() {
        let is_region = (next.len() == 2 && next.bytes().all(|b| b.is_ascii_alphabetic()))
            || (next.len() == 3 && next.bytes().all(|b| b.is_ascii_digit()));
        if is_region {
            let upper = next.to_ascii_uppercase();
            parts.push(upper.clone());
            region = Some(upper);
            let _ = subtags.next();
        }
    }
    for tail in subtags {
        parts.push(tail.to_ascii_lowercase());
    }
    let canonical = parts.join("-");
    if let Ok(parsed) = Language::parse(&canonical) {
        return (canonical, Some(parsed));
    }
    let build = |lang: &str| {
        let mut s = String::from(lang);
        if let Some(sc) = &script {
            s.push('-');
            s.push_str(sc);
        }
        if let Some(reg) = &region {
            s.push('-');
            s.push_str(reg);
        }
        s
    };
    if let Some(ext) = &first_extlang
        && let Ok(parsed) = Language::parse(&build(ext))
    {
        return (canonical, Some(parsed));
    }
    if let Ok(parsed) = Language::parse(&build(&primary)) {
        return (canonical, Some(parsed));
    }
    (canonical, None)
}
