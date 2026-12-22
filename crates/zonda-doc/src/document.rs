use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, Ticks, TimeError, TimeRange};

use crate::copy_doc::{CopyDoc, MAX_COPY_DOCS_PER_DELIVERABLE};
use crate::error::DocError;
use crate::media::{validate_path_reference, validate_relative_asset_path};
use crate::shape::ShapeLayer;
use crate::transcript::TranscriptAsset;

/// Maximum canvas or image pixel dimension accepted by `zonda-doc`.
pub const MAX_CANVAS_DIMENSION: u32 = 16_384;

/// Maximum number of ordered [`Page`]s accepted inside a single static [`Composition`].
pub const MAX_STATIC_PAGES: usize = 1_024;

/// Maximum UTF-8 byte length accepted for a single text [`Layer`].
pub const MAX_TEXT_LAYER_BYTES: usize = 64 * 1024;

/// Maximum ASCII byte length accepted for a BCP-47 language tag on a text [`Layer`].
pub const MAX_TEXT_LANGUAGE_TAG_BYTES: usize = 64;

/// Maximum UTF-8 byte length accepted for a font family name.
pub const MAX_FONT_FAMILY_BYTES: usize = 256;

/// Minimum font size in canvas pixels accepted for a text [`Layer`].
pub const MIN_FONT_SIZE: f32 = 1.0;

/// Maximum font size in canvas pixels accepted for a text [`Layer`].
pub const MAX_FONT_SIZE: f32 = 1_024.0;

/// Minimum OpenType/CSS font weight accepted for a text [`Layer`].
pub const MIN_FONT_WEIGHT: u16 = 1;

/// Maximum OpenType/CSS font weight accepted for a text [`Layer`].
pub const MAX_FONT_WEIGHT: u16 = 1_000;

/// Straight (non-premultiplied) sRGB RGBA color with components in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorRgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorRgba {
    /// Constructs a [`ColorRgba`] from 8-bit sRGB channels.
    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }
    }

    pub fn validate(&self) -> Result<(), DocError> {
        let Self { r, g, b, a } = *self;
        for (channel, field) in [
            (r, "color.r"),
            (g, "color.g"),
            (b, "color.b"),
            (a, "color.a"),
        ] {
            if !channel.is_finite() || !(0.0..=1.0).contains(&channel) {
                return Err(DocError::InvalidField {
                    field,
                    reason: "color channel must be finite and within [0.0, 1.0]",
                });
            }
        }
        Ok(())
    }
}

/// 2D affine transform applied around a layer's center in canvas pixels (`+x` right, `+y` down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform2D {
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// Clockwise rotation in degrees.
    pub rotation_deg: f32,
}

impl Transform2D {
    /// Returns the identity 2D transform (`x = 0, y = 0, scale = 1, rotation = 0`).
    pub const fn identity() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        }
    }

    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            x,
            y,
            scale_x,
            scale_y,
            rotation_deg,
        } = *self;
        for (value, field) in [
            (x, "transform.x"),
            (y, "transform.y"),
            (scale_x, "transform.scale_x"),
            (scale_y, "transform.scale_y"),
            (rotation_deg, "transform.rotation_deg"),
        ] {
            if !value.is_finite() {
                return Err(DocError::InvalidField {
                    field,
                    reason: "transform component must be finite",
                });
            }
        }
        Ok(())
    }
}

/// Media asset classification in `zonda-doc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    /// TrueType or OpenType font a text [`Layer`] selects by family name.
    Font,
}

/// Storage strategy used when ingesting a [`SmartMedia`] asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStorage {
    /// Small asset (`<= 25 MiB`) or AI-generated output copied non-destructively into `<project>/assets/`.
    CopiedAsset,
    /// Large asset (`> 25 MiB`) zero-byte copy-on-write reflinked into `<project>/assets/` on the same filesystem.
    ReflinkedAsset,
    /// Large asset referenced by canonical absolute path when OS reflinks are unavailable or cross-device (never hardlink or symlink).
    PathReference,
}

/// Non-destructive Smart Media asset reference stored inside `zonda.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartMedia {
    pub id: String,
    pub kind: MediaKind,
    pub storage: MediaStorage,
    /// Project-relative POSIX path strictly inside `assets/` for copied/reflinked assets,
    /// or canonical absolute source path for [`MediaStorage::PathReference`].
    pub asset_path: String,
    /// Lowercase 64-character SHA-256 hex digest of the source asset bytes.
    pub sha256: String,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    /// Exact probed media duration in `zonda-time` ticks for video assets (`None` for still images).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<Ticks>,
}

impl SmartMedia {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            id,
            kind,
            storage,
            asset_path,
            sha256,
            size_bytes,
            width,
            height,
            duration,
        } = self;

        validate_identifier(id, "media.id")?;
        match storage {
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
                let _ = validate_relative_asset_path(asset_path)?;
            }
            MediaStorage::PathReference => {
                let _ = validate_path_reference(asset_path)?;
            }
        }
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(DocError::InvalidField {
                field: "media.sha256",
                reason: "sha256 must be a 64-character lowercase hex digest",
            });
        }
        if *size_bytes == 0 {
            return Err(DocError::InvalidField {
                field: "media.size_bytes",
                reason: "asset size must be greater than zero",
            });
        }
        match kind {
            MediaKind::Image | MediaKind::Video => {
                validate_dimensions(*width, *height, "media.dimensions")?;
            }
            MediaKind::Audio => {
                if *width != 0 || *height != 0 {
                    return Err(DocError::InvalidField {
                        field: "media.dimensions",
                        reason: "audio SmartMedia must have zero visual dimensions",
                    });
                }
            }
            MediaKind::Font => {
                if *width != 0 || *height != 0 {
                    return Err(DocError::InvalidField {
                        field: "media.dimensions",
                        reason: "font SmartMedia must have zero visual dimensions",
                    });
                }
                if *storage == MediaStorage::PathReference {
                    return Err(DocError::InvalidField {
                        field: "media.storage",
                        reason: "font SmartMedia must be stored inside the Project",
                    });
                }
            }
        }
        match (kind, duration) {
            (MediaKind::Image, Some(_)) => {
                return Err(DocError::InvalidField {
                    field: "media.duration",
                    reason: "image smart media cannot declare a temporal duration",
                });
            }
            (MediaKind::Video | MediaKind::Audio, Some(dur)) if *dur <= Ticks::ZERO => {
                return Err(DocError::InvalidField {
                    field: "media.duration",
                    reason: "timed smart media duration must be strictly positive",
                });
            }
            (MediaKind::Font, Some(_)) => {
                return Err(DocError::InvalidField {
                    field: "media.duration",
                    reason: "font smart media cannot declare a temporal duration",
                });
            }
            (MediaKind::Image | MediaKind::Font, None)
            | (MediaKind::Video | MediaKind::Audio, Some(_) | None) => {}
        }
        Ok(())
    }
}

/// Horizontal paragraph alignment for a styled text [`Layer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlignment {
    Start,
    Center,
    End,
    Left,
    Right,
}

/// Typography styling for a multilingual text [`Layer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextStyle {
    /// Font family name (for example `"sans-serif"` or `"Liberation Sans"`).
    pub font_family: String,
    /// Font size in canvas pixels (`1.0..=1024.0`).
    pub font_size: f32,
    /// OpenType/CSS font weight (`1..=1000`, e.g., `400` regular, `700` bold).
    pub font_weight: u16,
    /// Straight sRGB RGBA fill color.
    pub color: ColorRgba,
    /// Horizontal paragraph alignment within the layout box.
    pub alignment: TextAlignment,
    /// Optional maximum line width in canvas pixels for automatic word wrapping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
}

impl TextStyle {
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            font_family,
            font_size,
            font_weight,
            color,
            alignment,
            max_width,
        } = self;

        if font_family.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "layer.content.style.font_family",
                reason: "font family cannot be empty or whitespace",
            });
        }
        if font_family.len() > MAX_FONT_FAMILY_BYTES {
            return Err(DocError::InvalidField {
                field: "layer.content.style.font_family",
                reason: "font family exceeds maximum length",
            });
        }
        if font_family.contains('\0') || font_family.chars().any(char::is_control) {
            return Err(DocError::InvalidField {
                field: "layer.content.style.font_family",
                reason: "font family cannot contain NUL or control characters",
            });
        }

        if !font_size.is_finite() || *font_size < MIN_FONT_SIZE || *font_size > MAX_FONT_SIZE {
            return Err(DocError::InvalidField {
                field: "layer.content.style.font_size",
                reason: "font size must be finite and within [1.0, 1024.0]",
            });
        }

        if *font_weight < MIN_FONT_WEIGHT || *font_weight > MAX_FONT_WEIGHT {
            return Err(DocError::InvalidField {
                field: "layer.content.style.font_weight",
                reason: "font weight must be within [1, 1000]",
            });
        }

        color.validate()?;

        match alignment {
            TextAlignment::Start
            | TextAlignment::Center
            | TextAlignment::End
            | TextAlignment::Left
            | TextAlignment::Right => {}
        }

        if let Some(width) = max_width
            && (!width.is_finite() || *width <= 0.0 || *width > MAX_CANVAS_DIMENSION as f32)
        {
            return Err(DocError::InvalidField {
                field: "layer.content.style.max_width",
                reason: "max_width must be finite, positive, and within maximum canvas width",
            });
        }

        Ok(())
    }
}

/// Validates a generic BCP-47 language tag (for example `"en"`, `"es"`, `"es-419"`, `"zh-Hant-TW"`,
/// `"zh-cmn-Hans-CN"`, `"de-DE-1901"`, or `"x-studio"`) structurally without any hardcoded
/// language allowlist.
pub fn validate_bcp47_language_tag(tag: &str) -> Result<(), DocError> {
    let invalid = |reason: &'static str| DocError::InvalidField {
        field: "layer.content.language",
        reason,
    };

    if tag.is_empty() {
        return Err(invalid("language tag cannot be empty"));
    }
    if tag.len() > MAX_TEXT_LANGUAGE_TAG_BYTES {
        return Err(invalid("language tag exceeds maximum length"));
    }
    if !tag.is_ascii()
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(invalid(
            "language tag must contain only ASCII alphanumeric characters and hyphens",
        ));
    }

    let mut subtags = tag.split('-');
    let Some(primary) = subtags.next() else {
        return Err(invalid("language tag missing primary language subtag"));
    };

    // Private-use-only BCP-47 tags: `x` followed by one or more 1..=8 alphanumeric subtags.
    if primary.eq_ignore_ascii_case("x") {
        let mut count = 0usize;
        for subtag in subtags {
            if subtag.is_empty() || subtag.len() > 8 {
                return Err(invalid("BCP-47 private-use subtag length must be within 1..=8"));
            }
            count = count.saturating_add(1);
        }
        if count == 0 {
            return Err(invalid(
                "BCP-47 private-use tag must contain at least one subtag after `x`",
            ));
        }
        return Ok(());
    }

    let primary_is_iso = (2..=3).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic());
    let primary_is_registered = (5..=8).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic());
    if !primary_is_iso && !primary_is_registered {
        return Err(invalid(
            "primary BCP-47 language subtag must be 2 to 3 (or 5 to 8) ASCII letters, or `x` private-use",
        ));
    }

    let mut rest = subtags.peekable();

    // Optional extended-language subtags (RFC 5646 §2.2.2: up to 3 `3ALPHA` subtags after a 2-3 letter primary).
    if primary_is_iso {
        let mut extlang_count = 0u8;
        while extlang_count < 3 {
            let Some(&next) = rest.peek() else {
                break;
            };
            if next.len() == 3 && next.bytes().all(|b| b.is_ascii_alphabetic()) {
                let _ = rest.next();
                extlang_count += 1;
            } else {
                break;
            }
        }
    }

    // Optional script subtag (4 ASCII letters) and/or region subtag (2 ASCII letters or 3 ASCII digits).
    let mut has_region = false;
    if let Some(&next) = rest.peek() {
        if next.len() == 4 && next.bytes().all(|b| b.is_ascii_alphabetic()) {
            let _ = rest.next();
            if let Some(&after_script) = rest.peek()
                && is_region_subtag(after_script)
            {
                let _ = rest.next();
                has_region = true;
            }
        } else if is_region_subtag(next) {
            let _ = rest.next();
            has_region = true;
        } else if next.len() == 2 || next.len() == 3 {
            return Err(invalid(
                "BCP-47 region subtag must be 2 ASCII letters or 3 ASCII digits",
            ));
        }
    }

    // Optional variant / extension / private-use subtags.
    let mut in_private_use = false;
    let mut in_extension = false;
    let mut expect_extension_value = false;
    let mut seen_singletons: BTreeSet<u8> = BTreeSet::new();
    let mut seen_variants: BTreeSet<String> = BTreeSet::new();

    for subtag in rest {
        if subtag.is_empty() || subtag.len() > 8 {
            return Err(invalid("BCP-47 subtag length must be within 1..=8"));
        }

        if in_private_use {
            expect_extension_value = false;
            continue;
        }

        if subtag.len() == 1 {
            if expect_extension_value {
                return Err(invalid(
                    "BCP-47 singleton subtag must be followed by at least one value subtag",
                ));
            }
            let Some(&singleton_byte) = subtag.as_bytes().first() else {
                return Err(invalid("empty BCP-47 singleton subtag"));
            };
            let lower = singleton_byte.to_ascii_lowercase();
            if lower == b'x' {
                in_private_use = true;
                in_extension = false;
                expect_extension_value = true;
            } else {
                if !seen_singletons.insert(lower) {
                    return Err(invalid("duplicate BCP-47 extension singleton subtag"));
                }
                in_extension = true;
                expect_extension_value = true;
            }
            continue;
        }

        if in_extension {
            if subtag.len() < 2 {
                return Err(invalid(
                    "BCP-47 extension subtag must be at least 2 characters",
                ));
            }
            expect_extension_value = false;
            continue;
        }

        // Otherwise must be a valid BCP-47 variant subtag (5..=8 alnum, or 4 alnum starting with digit).
        let is_variant = (5..=8).contains(&subtag.len())
            || (subtag.len() == 4
                && subtag
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit));
        if !is_variant {
            let reason = if has_region {
                "invalid BCP-47 variant or extension subtag"
            } else {
                "invalid BCP-47 script, region, or variant subtag"
            };
            return Err(invalid(reason));
        }
        if !seen_variants.insert(subtag.to_ascii_lowercase()) {
            return Err(invalid("duplicate BCP-47 variant subtag"));
        }
    }

    if expect_extension_value {
        return Err(invalid(
            "BCP-47 singleton subtag cannot terminate a language tag",
        ));
    }

    Ok(())
}

fn is_region_subtag(s: &str) -> bool {
    (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
        || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Addressable Layer content payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerKind {
    Image {
        media_id: String,
    },
    Text {
        /// UTF-8 text content to shape and render.
        text: String,
        /// Generic BCP-47 language tag (for example `"en"`, `"es"`, `"es-419"`, `"ja-JP"`).
        language: String,
        /// Typography styling (family, size, weight, color, alignment, wrapping).
        style: TextStyle,
    },
    Shape(ShapeLayer),
}

/// A visual element inside a [`Page`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub id: String,
    pub name: String,
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    pub opacity: f32,
    pub transform: Transform2D,
    pub content: LayerKind,
}

impl Layer {
    pub(crate) fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            id,
            name,
            visible,
            locked,
            opacity,
            transform,
            content,
        } = self;

        let _ = (visible, locked);
        validate_identifier(id, "layer.id")?;
        validate_label(name, "layer.name")?;
        if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
            return Err(DocError::InvalidField {
                field: "layer.opacity",
                reason: "opacity must be finite and within [0.0, 1.0]",
            });
        }
        transform.validate()?;
        match content {
            LayerKind::Image { media_id } => {
                validate_identifier(media_id, "layer.content.media_id")?;
            }
            LayerKind::Text {
                text,
                language,
                style,
            } => {
                if text.len() > MAX_TEXT_LAYER_BYTES {
                    return Err(DocError::TextTooLong {
                        actual: text.len(),
                        max: MAX_TEXT_LAYER_BYTES,
                    });
                }
                if text.contains('\0') {
                    return Err(DocError::InvalidField {
                        field: "layer.content.text",
                        reason: "text layer content cannot contain NUL bytes",
                    });
                }
                validate_bcp47_language_tag(language)?;
                style.validate()?;
            }
            LayerKind::Shape(shape) => {
                shape.validate()?;
            }
        }
        Ok(())
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_structure()?;
        match &self.content {
            LayerKind::Image { media_id } => {
                let Some(asset) = media.get(media_id) else {
                    return Err(DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    });
                };
                let reason = match asset.kind {
                    MediaKind::Image | MediaKind::Video => return Ok(()),
                    MediaKind::Audio => "image layer cannot reference audio SmartMedia",
                    MediaKind::Font => "image layer cannot reference font SmartMedia",
                };
                return Err(DocError::InvalidField {
                    field: "layer.content.media_id",
                    reason,
                });
            }
            LayerKind::Text {
                text: _,
                language: _,
                style: _,
            }
            | LayerKind::Shape(_) => {}
        }
        Ok(())
    }
}

/// A discrete 2D spatial frame within a static [`Composition`], evaluated at `t = 0`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub background: ColorRgba,
    /// Ordered back-to-front (painter's order).
    pub layers: Vec<Layer>,
}

impl Page {
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            id,
            name,
            width,
            height,
            background,
            layers,
        } = self;

        validate_identifier(id, "page.id")?;
        validate_label(name, "page.name")?;
        validate_dimensions(*width, *height, "page.dimensions")?;
        background.validate()?;

        let mut seen_layer_ids = BTreeSet::new();
        for layer in layers {
            layer.validate_structure()?;
            if !seen_layer_ids.insert(layer.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "page.layers",
                    reason: "duplicate layer id within page",
                });
            }
        }
        Ok(())
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_structure()?;
        for layer in &self.layers {
            layer.validate(media)?;
        }
        Ok(())
    }
}

/// Lane classification for a [`Track`] inside a [`Timeline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Overlay,
    Caption,
}

/// Bounded temporal segment placed on a [`Track`] mapping a source media interval onto exact
/// `zonda-time` Timeline ticks and rational playback rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub id: String,
    pub name: String,
    pub media_id: String,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    pub opacity: f32,
    pub transform: Transform2D,
}

impl Clip {
    /// Returns the half-open Timeline interval `[timeline_in, timeline_in + duration)`.
    pub fn timeline_range(&self) -> Result<TimeRange, DocError> {
        Ok(TimeRange::from_start_duration(
            self.timeline_in,
            self.duration,
        )?)
    }

    /// Returns the exact floored source-media end tick `source_in + floor(duration * playback_rate)`.
    pub fn source_out(&self) -> Result<Ticks, DocError> {
        let scaled = self.duration.checked_mul_rational(self.playback_rate)?;
        Ok(self.source_in.checked_add(scaled)?)
    }

    pub fn validate_structure(&self) -> Result<TimeRange, DocError> {
        let Self {
            id,
            name,
            media_id,
            timeline_in,
            duration,
            source_in,
            playback_rate,
            opacity,
            transform,
        } = self;

        validate_identifier(id, "clip.id")?;
        validate_label(name, "clip.name")?;
        validate_identifier(media_id, "clip.media_id")?;

        if *timeline_in < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "clip.timeline_in",
                reason: "clip timeline_in cannot be negative",
            });
        }
        if *duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "clip.duration",
                reason: "clip duration must be strictly positive",
            });
        }
        if *source_in < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "clip.source_in",
                reason: "clip source_in cannot be negative",
            });
        }
        if !playback_rate.is_positive() {
            return Err(DocError::InvalidField {
                field: "clip.playback_rate",
                reason: "clip playback_rate must be strictly positive",
            });
        }
        if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
            return Err(DocError::InvalidField {
                field: "clip.opacity",
                reason: "opacity must be finite and within [0.0, 1.0]",
            });
        }
        transform.validate()?;

        let range = self.timeline_range()?;
        // Verify source_out computation cannot overflow i64 ticks and stays strictly positive.
        let scaled_dur = duration.checked_mul_rational(*playback_rate)?;
        if scaled_dur <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "clip.duration",
                reason: "clip source span must be strictly positive",
            });
        }
        let _ = source_in.checked_add(scaled_dur)?;

        Ok(range)
    }

    pub fn validate(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        timeline_duration: Ticks,
        track_kind: TrackKind,
    ) -> Result<TimeRange, DocError> {
        self.validate_with_transcripts(media, &BTreeMap::new(), timeline_duration, track_kind)
    }

    pub fn validate_with_transcripts(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        transcripts: &BTreeMap<String, TranscriptAsset>,
        timeline_duration: Ticks,
        track_kind: TrackKind,
    ) -> Result<TimeRange, DocError> {
        let range = self.validate_structure()?;
        if range.end > timeline_duration {
            return Err(DocError::InvalidField {
                field: "clip.duration",
                reason: "clip interval exceeds timeline duration",
            });
        }

        let media_id = &self.media_id;
        match track_kind {
            TrackKind::Video => {
                let Some(asset) = media.get(media_id) else {
                    return Err(DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    });
                };
                match asset.kind {
                    MediaKind::Video => {}
                    MediaKind::Image | MediaKind::Audio | MediaKind::Font => {
                        return Err(DocError::InvalidField {
                            field: "clip.media_id",
                            reason: "video track clip must reference video SmartMedia",
                        });
                    }
                }
                if let Some(media_duration) = asset.duration {
                    // Exact i128 rational inequality:
                    // source_in + duration * (num / den) <= media_duration
                    let den = i128::from(self.playback_rate.den());
                    let lhs = i128::from(self.source_in.as_i64())
                        .checked_mul(den)
                        .and_then(|s| {
                            i128::from(self.duration.as_i64())
                                .checked_mul(i128::from(self.playback_rate.num()))
                                .and_then(|d| s.checked_add(d))
                        })
                        .ok_or(TimeError::Overflow)?;
                    let rhs = i128::from(media_duration.as_i64())
                        .checked_mul(den)
                        .ok_or(TimeError::Overflow)?;
                    if lhs > rhs {
                        return Err(DocError::InvalidField {
                            field: "clip.source_in",
                            reason: "clip source interval exceeds source media duration",
                        });
                    }
                }
            }
            TrackKind::Overlay => {
                let Some(asset) = media.get(media_id) else {
                    return Err(DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    });
                };
                match asset.kind {
                    MediaKind::Image => {}
                    MediaKind::Video | MediaKind::Audio | MediaKind::Font => {
                        return Err(DocError::InvalidField {
                            field: "clip.media_id",
                            reason: "overlay track clip must reference image SmartMedia",
                        });
                    }
                }
            }
            TrackKind::Caption => {
                if !transcripts.contains_key(media_id) {
                    return Err(DocError::MissingReference {
                        kind: "transcript",
                        id: media_id.clone(),
                    });
                }
            }
        }

        Ok(range)
    }
}

/// Horizontal lane within a [`Timeline`] establishing stacking order and non-overlapping [`Clip`]s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub kind: TrackKind,
    pub visible: bool,
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn validate_structure(&self) -> Result<(), DocError> {
        let Self {
            id,
            name,
            kind,
            visible,
            clips,
        } = self;

        let _ = (kind, visible);
        validate_identifier(id, "track.id")?;
        validate_label(name, "track.name")?;

        let mut seen_clip_ids = BTreeSet::new();
        let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
        for clip in clips {
            let range = clip.validate_structure()?;
            if !seen_clip_ids.insert(clip.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "track.clips",
                    reason: "duplicate clip id within track",
                });
            }
            for prev in &ranges {
                if prev.intersects(range) {
                    return Err(DocError::InvalidField {
                        field: "track.clips",
                        reason: "clips on the same track must not overlap",
                    });
                }
            }
            ranges.push(range);
        }

        Ok(())
    }

    pub fn validate(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        timeline_duration: Ticks,
    ) -> Result<(), DocError> {
        self.validate_with_transcripts(media, &BTreeMap::new(), timeline_duration)
    }

    pub fn validate_with_transcripts(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        transcripts: &BTreeMap<String, TranscriptAsset>,
        timeline_duration: Ticks,
    ) -> Result<(), DocError> {
        let Self {
            id,
            name,
            kind,
            visible,
            clips,
        } = self;

        let _ = visible;
        validate_identifier(id, "track.id")?;
        validate_label(name, "track.name")?;

        let mut seen_clip_ids = BTreeSet::new();
        let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
        for clip in clips {
            let range =
                clip.validate_with_transcripts(media, transcripts, timeline_duration, *kind)?;
            if !seen_clip_ids.insert(clip.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "track.clips",
                    reason: "duplicate clip id within track",
                });
            }
            for prev in &ranges {
                if prev.intersects(range) {
                    return Err(DocError::InvalidField {
                        field: "track.clips",
                        reason: "clips on the same track must not overlap",
                    });
                }
            }
            ranges.push(range);
        }

        Ok(())
    }
}

/// Ordered temporal container for a timed [`Composition`] expressed in exact `zonda-time` ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    pub width: u32,
    pub height: u32,
    pub background: ColorRgba,
    pub frame_rate: FrameRate,
    pub duration: Ticks,
    /// Ordered back-to-front (stacking order).
    pub tracks: Vec<Track>,
}

impl Timeline {
    /// Computes the exact number of frame ticks needed to cover `[0, duration)` at `frame_rate`
    /// using exact `i128` ceiling division (`ceil(duration * fps.num / (TICKS_PER_SECOND * fps.den))`).
    pub fn frame_count(&self) -> Result<u64, DocError> {
        self.frame_rate.validate()?;
        if self.duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "timeline.duration",
                reason: "timeline duration must be strictly positive",
            });
        }
        let numerator = i128::from(self.duration.as_i64())
            .checked_mul(i128::from(self.frame_rate.num))
            .ok_or(TimeError::Overflow)?;
        let denominator = i128::from(TICKS_PER_SECOND)
            .checked_mul(i128::from(self.frame_rate.den))
            .ok_or(TimeError::Overflow)?;
        let denom_minus_one = denominator.checked_sub(1).ok_or(TimeError::Overflow)?;
        let frames_i128 = numerator
            .checked_add(denom_minus_one)
            .ok_or(TimeError::Overflow)?
            / denominator;
        let frames_i64 = i64::try_from(frames_i128).map_err(|_| TimeError::Overflow)?;
        let frames_u64 = u64::try_from(frames_i64).map_err(|_| TimeError::Overflow)?;
        Ok(frames_u64.max(1))
    }

    /// Converts a zero-based frame index into its exact `zonda-time` [`Ticks`] timestamp.
    pub fn frame_tick(&self, frame_index: u64) -> Result<Ticks, DocError> {
        let index_i64 = i64::try_from(frame_index).map_err(|_| TimeError::Overflow)?;
        Ok(self.frame_rate.frame_to_ticks(index_i64)?)
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_with_transcripts(media, &BTreeMap::new())
    }

    pub fn validate_with_transcripts(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        transcripts: &BTreeMap<String, TranscriptAsset>,
    ) -> Result<(), DocError> {
        let Self {
            width,
            height,
            background,
            frame_rate,
            duration,
            tracks,
        } = self;

        validate_dimensions(*width, *height, "timeline.dimensions")?;
        background.validate()?;
        frame_rate.validate()?;
        if *duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "timeline.duration",
                reason: "timeline duration must be strictly positive",
            });
        }

        let mut seen_track_ids = BTreeSet::new();
        let mut seen_clip_ids = BTreeSet::new();
        for track in tracks {
            track.validate_with_transcripts(media, transcripts, *duration)?;
            if !seen_track_ids.insert(track.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "timeline.tracks",
                    reason: "duplicate track id within timeline",
                });
            }
            for clip in &track.clips {
                if !seen_clip_ids.insert(clip.id.as_str()) {
                    return Err(DocError::InvalidField {
                        field: "timeline.tracks",
                        reason: "duplicate clip id across tracks in timeline",
                    });
                }
            }
        }
        Ok(())
    }
}

/// Composition structural variant: ordered static Pages (`t = 0` fast path) or timed `zonda-time` Timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompositionKind {
    Static { pages: Vec<Page> },
    Timed { timeline: Timeline },
}

/// Bounded spatial and/or temporal canvas holding an ordered hierarchy of Layers or Tracks/Clips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Composition {
    pub id: String,
    pub name: String,
    pub body: CompositionKind,
}

impl Composition {
    /// Returns the ordered [`Page`] slice for a static [`Composition`].
    pub fn pages(&self) -> &[Page] {
        match &self.body {
            CompositionKind::Static { pages } => pages.as_slice(),
            CompositionKind::Timed { timeline: _ } => &[],
        }
    }

    /// Returns the number of ordered [`Page`]s in this static [`Composition`].
    pub fn page_count(&self) -> usize {
        self.pages().len()
    }

    /// Looks up a [`Page`] by its unique identifier within this [`Composition`].
    pub fn page(&self, page_id: &str) -> Option<&Page> {
        self.pages().iter().find(|page| page.id == page_id)
    }

    /// Inserts a validated [`Page`] at `index` (or appends to the end when `index` is `None`).
    pub fn add_page(&mut self, page: Page, index: Option<usize>) -> Result<(), DocError> {
        page.validate_structure()?;
        match &mut self.body {
            CompositionKind::Static { pages } => {
                if pages.len() >= MAX_STATIC_PAGES {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "static composition exceeds maximum supported page count",
                    });
                }
                if pages.iter().any(|existing| existing.id == page.id) {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "duplicate page id within composition",
                    });
                }
                let insert_at = match index {
                    Some(i) if i <= pages.len() => i,
                    Some(_) => {
                        return Err(DocError::InvalidField {
                            field: "composition.pages",
                            reason: "page insert index out of bounds",
                        });
                    }
                    None => pages.len(),
                };
                pages.insert(insert_at, page);
                Ok(())
            }
            CompositionKind::Timed { timeline: _ } => Err(DocError::InvalidField {
                field: "composition.body",
                reason: "page operations apply only to static compositions",
            }),
        }
    }

    /// Moves the [`Page`] with `page_id` to `new_index`, preserving the relative order of other pages.
    pub fn reorder_page(&mut self, page_id: &str, new_index: usize) -> Result<(), DocError> {
        match &mut self.body {
            CompositionKind::Static { pages } => {
                let Some(old_index) = pages.iter().position(|page| page.id == page_id) else {
                    return Err(DocError::MissingReference {
                        kind: "page",
                        id: page_id.to_string(),
                    });
                };
                if new_index >= pages.len() {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "page reorder target index out of bounds",
                    });
                }
                if old_index != new_index {
                    let page = pages.remove(old_index);
                    pages.insert(new_index, page);
                }
                Ok(())
            }
            CompositionKind::Timed { timeline: _ } => Err(DocError::InvalidField {
                field: "composition.body",
                reason: "page operations apply only to static compositions",
            }),
        }
    }

    /// Removes and returns the [`Page`] with `page_id`, refusing to remove the last remaining page.
    pub fn remove_page(&mut self, page_id: &str) -> Result<Page, DocError> {
        match &mut self.body {
            CompositionKind::Static { pages } => {
                let Some(index) = pages.iter().position(|page| page.id == page_id) else {
                    return Err(DocError::MissingReference {
                        kind: "page",
                        id: page_id.to_string(),
                    });
                };
                if pages.len() <= 1 {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "cannot remove the last remaining page from a static composition",
                    });
                }
                Ok(pages.remove(index))
            }
            CompositionKind::Timed { timeline: _ } => Err(DocError::InvalidField {
                field: "composition.body",
                reason: "page operations apply only to static compositions",
            }),
        }
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_with_transcripts(media, &BTreeMap::new())
    }

    pub fn validate_with_transcripts(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        transcripts: &BTreeMap<String, TranscriptAsset>,
    ) -> Result<(), DocError> {
        let Self { id, name, body } = self;

        validate_identifier(id, "composition.id")?;
        validate_label(name, "composition.name")?;

        match body {
            CompositionKind::Static { pages } => {
                if pages.is_empty() {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "static composition must contain at least 1 page",
                    });
                }
                if pages.len() > MAX_STATIC_PAGES {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "static composition exceeds maximum supported page count",
                    });
                }
                let mut seen_page_ids = BTreeSet::new();
                for page in pages {
                    page.validate(media)?;
                    if !seen_page_ids.insert(page.id.as_str()) {
                        return Err(DocError::InvalidField {
                            field: "composition.pages",
                            reason: "duplicate page id within composition",
                        });
                    }
                }
            }
            CompositionKind::Timed { timeline } => {
                timeline.validate_with_transcripts(media, transcripts)?;
            }
        }
        Ok(())
    }
}

/// Target export format for a [`Deliverable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Png,
    Jpg,
    Webp,
    Pdf,
    Mp4,
}

impl ExportFormat {
    /// Returns the canonical lowercase file extension for this export format (without leading dot).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
            Self::Pdf => "pdf",
            Self::Mp4 => "mp4",
        }
    }
}

/// Concrete exportable output unit binding target format, dimensions, and attached Copy Docs to a [`Composition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deliverable {
    pub id: String,
    pub name: String,
    pub composition_id: String,
    pub format: ExportFormat,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy_docs: Vec<CopyDoc>,
}

impl Deliverable {
    pub fn validate(
        &self,
        compositions: &BTreeMap<String, Composition>,
    ) -> Result<(), DocError> {
        let Self {
            id,
            name,
            composition_id,
            format,
            width,
            height,
            copy_docs,
        } = self;

        validate_identifier(id, "deliverable.id")?;
        validate_label(name, "deliverable.name")?;
        validate_identifier(composition_id, "deliverable.composition_id")?;
        if !compositions.contains_key(composition_id) {
            return Err(DocError::MissingReference {
                kind: "composition",
                id: composition_id.clone(),
            });
        }
        match format {
            ExportFormat::Png
            | ExportFormat::Jpg
            | ExportFormat::Webp
            | ExportFormat::Pdf
            | ExportFormat::Mp4 => {}
        }
        validate_dimensions(*width, *height, "deliverable.dimensions")?;
        if copy_docs.len() > MAX_COPY_DOCS_PER_DELIVERABLE {
            return Err(DocError::InvalidField {
                field: "deliverable.copy_docs",
                reason: "deliverable exceeds maximum attached copy docs",
            });
        }
        let mut seen_ids = BTreeSet::new();
        let mut seen_paths = BTreeSet::new();
        for doc in copy_docs {
            doc.validate()?;
            if !seen_ids.insert(doc.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "deliverable.copy_docs",
                    reason: "duplicate copy doc id within deliverable",
                });
            }
            if !seen_paths.insert(doc.path.as_str()) {
                return Err(DocError::InvalidField {
                    field: "deliverable.copy_docs",
                    reason: "duplicate copy doc path within deliverable",
                });
            }
        }
        Ok(())
    }
}

pub fn validate_identifier(id: &str, field: &'static str) -> Result<(), DocError> {
    if id.trim().is_empty() {
        return Err(DocError::InvalidField {
            field,
            reason: "identifier cannot be empty or whitespace",
        });
    }
    if id.contains('\0') || id.chars().any(char::is_control) {
        return Err(DocError::InvalidField {
            field,
            reason: "identifier cannot contain NUL or control characters",
        });
    }
    if id.contains('/') || id.contains('\\') || id == "." || id == ".." {
        return Err(DocError::InvalidField {
            field,
            reason: "identifier cannot contain path separators or relative segments",
        });
    }
    Ok(())
}

pub fn validate_label(name: &str, field: &'static str) -> Result<(), DocError> {
    if name.trim().is_empty() {
        return Err(DocError::InvalidField {
            field,
            reason: "name cannot be empty or whitespace",
        });
    }
    if name.contains('\0') {
        return Err(DocError::InvalidField {
            field,
            reason: "name cannot contain NUL bytes",
        });
    }
    Ok(())
}

fn validate_dimensions(width: u32, height: u32, field: &'static str) -> Result<(), DocError> {
    if width == 0 || height == 0 {
        return Err(DocError::InvalidField {
            field,
            reason: "width and height must be greater than zero",
        });
    }
    if width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(DocError::InvalidField {
            field,
            reason: "dimensions exceed maximum supported canvas size",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_and_transform_validation_rejects_non_finite_and_out_of_range() {
        assert!(ColorRgba::from_u8(20, 40, 60, 255).validate().is_ok());
        assert!(
            ColorRgba {
                r: -0.1,
                g: 0.0,
                b: 0.0,
                a: 1.0
            }
            .validate()
            .is_err()
        );
        assert!(
            ColorRgba {
                r: f32::NAN,
                g: 0.0,
                b: 0.0,
                a: 1.0
            }
            .validate()
            .is_err()
        );
        assert!(
            Transform2D {
                x: 0.0,
                y: f32::INFINITY,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn add_page_rejects_invalid_page_structure_without_mutating() {
        let mut comp = Composition {
            id: "c1".to_string(),
            name: "Deck".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![],
                }],
            },
        };

        let zero_dim = Page {
            id: "p2".to_string(),
            name: "Bad".to_string(),
            width: 0,
            height: 64,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![],
        };
        assert!(comp.add_page(zero_dim, None).is_err());

        let bad_id = Page {
            id: "../escape".to_string(),
            name: "Bad".to_string(),
            width: 64,
            height: 64,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers: vec![],
        };
        assert!(comp.add_page(bad_id, None).is_err());
        assert_eq!(comp.page_count(), 1);
    }

    #[test]
    fn timeline_validation_rejects_duplicate_clip_id_across_tracks() {
        let mut media = BTreeMap::new();
        media.insert(
            "v1".to_string(),
            SmartMedia {
                id: "v1".to_string(),
                kind: MediaKind::Video,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/v1.mp4".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                width: 128,
                height: 96,
                duration: None,
            },
        );
        let one_sec = Ticks::from_seconds(1).expect("1s");
        let make_clip = |source_in: Ticks| Clip {
            id: "c1".to_string(),
            name: "Duplicate".to_string(),
            media_id: "v1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: one_sec,
            source_in,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D {
                x: 64.0,
                y: 48.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        };
        let timeline = Timeline {
            width: 128,
            height: 96,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            frame_rate: FrameRate::FPS_30,
            duration: one_sec,
            tracks: vec![
                Track {
                    id: "track-a".to_string(),
                    name: "Track A".to_string(),
                    kind: TrackKind::Video,
                    visible: true,
                    clips: vec![make_clip(Ticks::ZERO)],
                },
                Track {
                    id: "track-b".to_string(),
                    name: "Track B".to_string(),
                    kind: TrackKind::Video,
                    visible: true,
                    clips: vec![make_clip(Ticks::from_millis(500).expect("500ms"))],
                },
            ],
        };
        let err = timeline
            .validate(&media)
            .expect_err("duplicate clip id across tracks must fail");
        assert!(matches!(
            err,
            DocError::InvalidField {
                field: "timeline.tracks",
                ..
            }
        ));
    }

    #[test]
    fn bcp47_validator_handles_variants_extensions_and_rejects_malformed_subtags() {
        for ok in [
            "en",
            "es",
            "es-AR",
            "es-419",
            "zh-Hant-TW",
            "zh-cmn-Hans-CN",
            "ca-ES-valencia",
            "de-DE-1901",
            "en-US-u-ca-gregory",
            "es-x-custom-1",
            "x-studio",
            "x-studio-studio",
            "en-x-dup-dup",
            "de-1996",
        ] {
            assert!(
                validate_bcp47_language_tag(ok).is_ok(),
                "expected `{ok}` to be valid BCP-47"
            );
        }
        for bad in [
            "",
            "x",
            "en_US",
            "en-12",
            "en-1a2",
            "en-u",
            "en-u-a-b",
            "en-u-ca-u-tz",
            "en-x",
            "en-123456789",
            "e-US",
            "engl",
            "de-DE-1901-1901",
            "ca-ES-valencia-VALENCIA",
            "zh-aaa-bbb-ccc-ddd",
        ] {
            assert!(
                validate_bcp47_language_tag(bad).is_err(),
                "expected `{bad}` to be rejected as invalid BCP-47"
            );
        }
    }
}
