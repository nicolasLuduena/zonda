//! Bounded, panic-free validation of font files imported as [`MediaKind::Font`] Smart Media.
//!
//! Font files are untrusted input: every size, count, and offset is checked here before any
//! shaping or rasterization code sees the bytes.
//!
//! [`MediaKind::Font`]: crate::MediaKind::Font

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use read_fonts::types::{NameId, Tag};
use read_fonts::{FontRef, TableProvider, tables::name::Name};

use crate::document::MAX_FONT_FAMILY_BYTES;
use crate::error::DocError;
use crate::media::{MAX_COPY_IMPORT_BYTES, sha256_bytes};
use crate::paths::validate_no_traversal;

/// Maximum size of a font file. Fonts are always copied into `<project>/assets/`, so they share the
/// Smart Media copy limit.
pub const MAX_FONT_FILE_BYTES: u64 = MAX_COPY_IMPORT_BYTES;

/// Maximum entries accepted in a font's table directory (real fonts stay below 40).
const MAX_FONT_TABLES: usize = 128;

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

/// Layout box of measured text, and the fallback it needed, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct TextMeasurement {
    /// `[width, height]` in canvas pixels.
    pub size: [f32; 2],
    pub font_fallback: Option<FontFallback>,
}

impl From<[f32; 2]> for TextMeasurement {
    fn from(size: [f32; 2]) -> Self {
        Self {
            size,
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

    let names = font.name().map_err(|_| invalid("missing `name` table"))?;
    [NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME]
        .into_iter()
        .find_map(|id| usable_name(&names, id))
        .ok_or(invalid("font has no usable family name"))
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
                .any(|ch| ch.is_control() || ch == char::REPLACEMENT_CHARACTER);
        if is_usable {
            best = Some((rank, name.to_string()));
        }
    }
    best.map(|(_, name)| name)
}
