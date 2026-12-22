//! Bounded, panic-free validation of font files imported as [`MediaKind::Font`] Smart Media.
//!
//! Font files are untrusted input: the file size, the table directory and the counts that affect a
//! whole font are checked here before any shaping or rasterization code sees the bytes. The rules in
//! the layout tables are not checked: a valid font can still make shaping run almost without end,
//! use a lot of memory or overflow the stack (#193).
//!
//! [`MediaKind::Font`]: crate::MediaKind::Font

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use read_fonts::types::{NameId, Tag};
use read_fonts::{
    FontRef, TableProvider,
    tables::{name::Name, variations::ItemVariationStore},
};
use serde::{Deserialize, Serialize};

use crate::document::MAX_FONT_FAMILY_BYTES;
use crate::error::DocError;
use crate::media::{MAX_COPY_IMPORT_BYTES, sha256_bytes};
use crate::paths::validate_no_traversal;

/// Maximum size of a font file. Fonts are always copied into `<project>/assets/`, so they share the
/// Smart Media copy limit.
pub const MAX_FONT_FILE_BYTES: u64 = MAX_COPY_IMPORT_BYTES;

/// Maximum entries accepted in a font's table directory (real fonts stay below 40).
const MAX_FONT_TABLES: usize = 128;

/// The tables shaping and rasterizing need. Everything else is left out of a loaded font: hinting
/// programs, bitmaps, colour glyphs, SVG, and Apple's layout tables (`morx`, `kerx`, `trak`).
///
/// This does not make shaping safe: `GSUB` and `GPOS` can still describe unbounded work (#193).
pub const LOADED_FONT_TABLES: [&[u8; 4]; 23] = [
    b"BASE", b"CFF ", b"CFF2", b"GDEF", b"GPOS", b"GSUB", b"HVAR", b"MVAR", b"OS/2", b"STAT",
    b"avar", b"cmap", b"fvar", b"glyf", b"gvar", b"head", b"hhea", b"hmtx", b"kern", b"loca",
    b"maxp", b"name", b"post",
];

/// Maximum variation axes and `kern` subtables. Shaping visits all of them for every glyph.
const MAX_FONT_AXES: u16 = 64;
const MAX_KERN_SUBTABLES: usize = 64;

/// Maximum axis values read to adjust one font-wide metric or one axis of a variable font.
const MAX_FONT_VARIATION_WORK: usize = 16_384;

/// Range the OpenType specification allows for `head.unitsPerEm`.
const UNITS_PER_EM_RANGE: std::ops::RangeInclusive<u16> = 16..=16_384;

const SFNT_MAGICS: [&[u8]; 3] = [&[0x00, 0x01, 0x00, 0x00], b"OTTO", b"true"];
const FONT_CONTAINER_MAGICS: [&[u8]; 3] = [b"ttcf", b"wOFF", b"wOF2"];
const FONT_EXTENSIONS: [&str; 6] = ["ttf", "otf", "ttc", "otc", "woff", "woff2"];

/// Identity of a validated font file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontProbe {
    /// Family name a text [`Layer`](crate::Layer) uses to select this font.
    pub family_name: String,
    pub size_bytes: u64,
    /// Lowercase 64-character SHA-256 hex digest of the probed bytes.
    pub sha256: String,
}

/// Text that did not render in the family its style asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFallback {
    /// Family name exactly as written in the style.
    pub requested: String,
    /// Family name of the face used instead.
    pub resolved: String,
}

/// Whether text that names an imported font's family is drawn with that font.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontUsage {
    Used,
    /// Another font of the same family comes first, so this one draws at most the characters that
    /// the other lacks. Text styles choose a family and a weight only. The font closest to
    /// normal width wins, then an upright one, so an italic can be shadowed too.
    Shadowed,
    /// The font file could not be loaded, or the fonts of the Project are too many or too large
    /// together.
    NotLoaded,
}

/// What a text style can do with an imported font.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFont {
    /// Family name a text style uses to select the font.
    pub family_name: String,
    pub usage: FontUsage,
    /// Media ids of the imported fonts that text used first, at one weight or more, until this one
    /// was imported. A new font takes over the weights that it matches better. Among fonts of the
    /// same family and style the lowest media id wins, so it can also hide an older one completely.
    ///
    /// Leaves out text that a bundled font drew, and characters that a font only filled in for
    /// another one.
    ///
    /// Only filled in right after an import.
    pub replaces: Vec<String>,
}

/// Layout box of measured text, what it paints, and the fallback it needed, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct TextMeasurement {
    /// `[width, height]` of the layout box in canvas pixels.
    pub size: [f32; 2],
    /// `[left, top, right, bottom]` in canvas pixels from the top left corner of the layout box:
    /// the layout box itself, grown to cover a caption's pill, outline and shadow.
    pub visual_bounds: [f32; 4],
    pub font_fallback: Option<FontFallback>,
}

impl From<[f32; 2]> for TextMeasurement {
    fn from(size: [f32; 2]) -> Self {
        let [width, height] = size;
        Self {
            size,
            visual_bounds: [0.0, 0.0, width, height],
            font_fallback: None,
        }
    }
}

/// Returns `true` when a file claims to be a font, by extension or by leading bytes, so it must be
/// validated as one instead of being handed to the image or audio/video probes.
pub fn is_font_candidate(path: &Path, leading_bytes: &[u8]) -> bool {
    let has_font_extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            FONT_EXTENSIONS
                .iter()
                .any(|font_ext| font_ext.eq_ignore_ascii_case(ext))
        });
    has_font_extension
        || SFNT_MAGICS
            .iter()
            .chain(&FONT_CONTAINER_MAGICS)
            .any(|magic| leading_bytes.starts_with(magic))
}

/// Reads a font file into memory, checking that it is a regular file of `1..=MAX_FONT_FILE_BYTES`
/// bytes (and exactly `expected_size` bytes when given) before reading any of it.
pub fn read_font_file(path: &Path, expected_size: Option<u64>) -> Result<Vec<u8>, DocError> {
    validate_no_traversal(path)?;
    let io_err = |source| DocError::Io {
        path: path.to_path_buf(),
        source,
    };
    // Checked before opening: opening a FIFO would block.
    if !fs::metadata(path).map_err(io_err)?.is_file() {
        return Err(DocError::InvalidFont {
            reason: "font must be a regular file",
        });
    }
    let file = File::open(path).map_err(io_err)?;
    let size_bytes = file.metadata().map_err(io_err)?.len();
    if size_bytes == 0 {
        return Err(DocError::InvalidFont {
            reason: "font file is empty",
        });
    }
    if size_bytes > MAX_FONT_FILE_BYTES {
        return Err(DocError::AssetTooLarge {
            actual: size_bytes,
            max: MAX_FONT_FILE_BYTES,
        });
    }
    if expected_size.is_some_and(|expected| expected != size_bytes) {
        return Err(DocError::InvalidFont {
            reason: "font file size differs from its Smart Media record",
        });
    }

    let mut bytes = Vec::new();
    file.take(size_bytes)
        .read_to_end(&mut bytes)
        .map_err(io_err)?;
    if u64::try_from(bytes.len()) != Ok(size_bytes) {
        return Err(DocError::InvalidFont {
            reason: "font file changed while it was read",
        });
    }
    Ok(bytes)
}

/// Reads and validates a font file without mutating it.
pub fn probe_font_file(path: &Path) -> Result<FontProbe, DocError> {
    let bytes = read_font_file(path, None)?;
    Ok(FontProbe {
        family_name: font_family_name(&bytes)?,
        size_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256: sha256_bytes(&bytes),
    })
}

/// Validates the structure of a TrueType or OpenType font and returns its family name.
///
/// Rejects collections, compressed web fonts, tables outside the file, fonts without outlines or a
/// character map, and unusable family names.
pub fn font_family_name(bytes: &[u8]) -> Result<String, DocError> {
    let invalid = |reason| DocError::InvalidFont { reason };

    if !SFNT_MAGICS.iter().any(|magic| bytes.starts_with(magic)) {
        return Err(invalid("only TrueType and OpenType fonts are supported"));
    }
    let font = FontRef::new(bytes).map_err(|_| invalid("table directory is malformed"))?;
    let records = font.table_directory().table_records();
    if records.len() > MAX_FONT_TABLES {
        return Err(invalid("table directory has too many tables"));
    }
    for record in records {
        let end = u64::from(record.offset()).saturating_add(u64::from(record.length()));
        if usize::try_from(end).map_or(true, |end| end > bytes.len()) {
            return Err(invalid("table lies outside the file"));
        }
    }

    // Loading a font copies each of these tables, so tables that share data must not add up to more
    // than the file.
    let loaded_bytes = LOADED_FONT_TABLES
        .into_iter()
        .filter_map(|tag| font.table_data(Tag::new(tag)))
        .fold(0_usize, |total, table| total.saturating_add(table.len()));
    if loaded_bytes > bytes.len() {
        return Err(invalid("tables overlap"));
    }

    let has = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).is_some();
    if !(has(b"glyf") && has(b"loca") || has(b"CFF ") || has(b"CFF2")) {
        return Err(invalid("font has no scalable outlines"));
    }
    let head = font.head().map_err(|_| invalid("missing `head` table"))?;
    if !UNITS_PER_EM_RANGE.contains(&head.units_per_em()) {
        return Err(invalid("units per em is out of range"));
    }
    let maxp = font.maxp().map_err(|_| invalid("missing `maxp` table"))?;
    if maxp.num_glyphs() == 0 {
        return Err(invalid("font has no glyphs"));
    }
    let _ = font.hhea().map_err(|_| invalid("missing `hhea` table"))?;
    let _ = font.hmtx().map_err(|_| invalid("missing `hmtx` table"))?;
    if font
        .cmap()
        .map_or(true, |cmap| cmap.best_subtable().is_none())
    {
        return Err(invalid("missing Unicode character map"));
    }

    if font
        .fvar()
        .is_ok_and(|fvar| fvar.axis_count() > MAX_FONT_AXES)
    {
        return Err(invalid("font has too many variation axes"));
    }
    if font
        .kern()
        .is_ok_and(|kern| kern.subtables().nth(MAX_KERN_SUBTABLES).is_some())
    {
        return Err(invalid("font has too many kerning tables"));
    }
    // Both tables apply to the whole font, and `avar` has a store from version 2 on.
    let metrics = font
        .mvar()
        .ok()
        .and_then(|mvar| mvar.item_variation_store());
    let axes = font.avar().ok().and_then(|avar| avar.var_store());
    if [metrics, axes]
        .into_iter()
        .flatten()
        .flatten()
        .any(|store| variation_work(&store) > MAX_FONT_VARIATION_WORK)
    {
        return Err(invalid("font has too many variation regions"));
    }

    let names = font.name().map_err(|_| invalid("missing `name` table"))?;
    [NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME]
        .into_iter()
        .find_map(|id| usable_name(&names, id))
        .ok_or(invalid("font has no usable family name"))
}

/// Axis values read by the most expensive adjustment in `store`: every axis of every region.
fn variation_work(store: &ItemVariationStore<'_>) -> usize {
    let axes = store
        .variation_region_list()
        .map_or(0, |regions| usize::from(regions.axis_count()));
    store
        .item_variation_data()
        .iter()
        .flatten()
        .flatten()
        .map(|data| usize::from(data.region_index_count()).saturating_mul(axes))
        .max()
        .unwrap_or(0)
}

/// Picks the English (else the first) record for `id` that can be typed as a text style family.
fn usable_name(names: &Name<'_>, id: NameId) -> Option<String> {
    const WINDOWS_ENGLISH_US: u16 = 0x0409;
    const MAC_ENGLISH: u16 = 0;

    let mut best: Option<(u8, String)> = None;
    for record in names
        .name_record()
        .iter()
        .filter(|record| record.name_id() == id)
    {
        let rank = match record.language_id() {
            WINDOWS_ENGLISH_US => 2,
            MAC_ENGLISH => 1,
            _ => 0,
        };
        if best
            .as_ref()
            .is_some_and(|(best_rank, _)| *best_rank >= rank)
        {
            continue;
        }
        let Ok(text) = record.string(names.string_data()) else {
            continue;
        };
        // One char past the limit is enough to reject an oversized name without decoding it all.
        let name: String = text
            .chars()
            .take(MAX_FONT_FAMILY_BYTES.saturating_add(1))
            .collect();
        let name = name.trim();
        let is_usable = !name.is_empty()
            && name.len() <= MAX_FONT_FAMILY_BYTES
            && !name
                .chars()
                .any(|ch| ch.is_control() || is_invisible(ch) || ch == char::REPLACEMENT_CHARACTER)
            && !name.chars().all(is_joiner);
        if is_usable {
            best = Some((rank, name.to_string()));
        }
    }
    best.map(|(_, name)| name)
}

/// Zero-width characters that names in Persian and Indic scripts need between their letters.
fn is_joiner(ch: char) -> bool {
    matches!(ch, '\u{200C}' | '\u{200D}')
}

/// Characters that hide or reorder the text around them, so two different names could look alike.
///
/// [Joiners](is_joiner) are not in the list.
fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{E0000}'..='\u{E01EF}'
    )
}
