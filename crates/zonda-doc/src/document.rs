use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::DocError;
use crate::media::{MAX_COPY_IMPORT_BYTES, validate_relative_asset_path};

/// Maximum canvas or image pixel dimension accepted by `zonda-doc`.
pub const MAX_CANVAS_DIMENSION: u32 = 16_384;

/// Maximum number of ordered [`Page`]s accepted inside a single static [`Composition`].
pub const MAX_STATIC_PAGES: usize = 1_024;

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
}

/// Storage strategy used when ingesting a [`SmartMedia`] asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStorage {
    /// Small asset copied non-destructively into `<project>/assets/`.
    CopiedAsset,
}

/// Non-destructive Smart Media asset reference stored inside `zonda.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartMedia {
    pub id: String,
    pub kind: MediaKind,
    pub storage: MediaStorage,
    /// Project-relative POSIX path strictly inside `assets/` (for example `assets/quad.png`).
    pub asset_path: String,
    /// Lowercase 64-character SHA-256 hex digest of the copied asset bytes.
    pub sha256: String,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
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
        } = self;

        validate_identifier(id, "media.id")?;
        match kind {
            MediaKind::Image => {}
        }
        match storage {
            MediaStorage::CopiedAsset => {}
        }
        let _ = validate_relative_asset_path(asset_path)?;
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
        if *size_bytes == 0 || *size_bytes > MAX_COPY_IMPORT_BYTES {
            return Err(DocError::AssetTooLarge {
                actual: *size_bytes,
                max: MAX_COPY_IMPORT_BYTES,
            });
        }
        validate_dimensions(*width, *height, "media.dimensions")?;
        Ok(())
    }
}

/// Addressable Layer content payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerKind {
    Image { media_id: String },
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
        }
        Ok(())
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        self.validate_structure()?;
        match &self.content {
            LayerKind::Image { media_id } => {
                if !media.contains_key(media_id) {
                    return Err(DocError::MissingReference {
                        kind: "smart_media",
                        id: media_id.clone(),
                    });
                }
            }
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
    pub(crate) fn validate_structure(&self) -> Result<(), DocError> {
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

/// Composition structural variant (ordered static Pages; timed Timeline lands in V1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompositionKind {
    Static { pages: Vec<Page> },
}

/// Bounded spatial canvas holding an ordered hierarchy of Layers.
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
        }
    }

    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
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
}

impl ExportFormat {
    /// Returns the canonical lowercase file extension for this export format (without leading dot).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
            Self::Pdf => "pdf",
        }
    }
}

/// Concrete exportable output unit binding target format and dimensions to a [`Composition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deliverable {
    pub id: String,
    pub name: String,
    pub composition_id: String,
    pub format: ExportFormat,
    pub width: u32,
    pub height: u32,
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
            ExportFormat::Png | ExportFormat::Jpg | ExportFormat::Webp | ExportFormat::Pdf => {}
        }
        validate_dimensions(*width, *height, "deliverable.dimensions")?;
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
}
