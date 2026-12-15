use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::DocError;
use crate::media::{MAX_COPY_IMPORT_BYTES, validate_relative_asset_path};

/// Maximum canvas or image pixel dimension accepted by `zonda-doc`.
pub const MAX_CANVAS_DIMENSION: u32 = 16_384;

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
    pub opacity: f32,
    pub transform: Transform2D,
    pub content: LayerKind,
}

impl Layer {
    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        let Self {
            id,
            name,
            visible,
            opacity,
            transform,
            content,
        } = self;

        let _ = visible;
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
    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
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
            layer.validate(media)?;
            if !seen_layer_ids.insert(layer.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "page.layers",
                    reason: "duplicate layer id within page",
                });
            }
        }
        Ok(())
    }
}

/// Composition structural variant (static Page-based in A2; timed Timeline lands in V1).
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
    pub fn validate(&self, media: &BTreeMap<String, SmartMedia>) -> Result<(), DocError> {
        let Self { id, name, body } = self;

        validate_identifier(id, "composition.id")?;
        validate_label(name, "composition.name")?;

        match body {
            CompositionKind::Static { pages } => {
                if pages.len() != 1 {
                    return Err(DocError::InvalidField {
                        field: "composition.pages",
                        reason: "static composition must contain exactly 1 page in A2",
                    });
                }
                for page in pages {
                    page.validate(media)?;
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
            ExportFormat::Png => {}
        }
        validate_dimensions(*width, *height, "deliverable.dimensions")?;
        Ok(())
    }
}

pub(crate) fn validate_identifier(id: &str, field: &'static str) -> Result<(), DocError> {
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

fn validate_label(name: &str, field: &'static str) -> Result<(), DocError> {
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
}
