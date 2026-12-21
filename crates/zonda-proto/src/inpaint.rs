use std::path::Path;

use serde::{Deserialize, Serialize};
use zonda_doc::{INTERNALS_DIR_NAME, validate_identifier, validate_no_traversal};

use crate::error::ProtoError;

/// Maximum UTF-8 byte length for an `inpaint_edit` prompt.
pub const MAX_INPAINT_PROMPT_BYTES: usize = 4_096;

/// Maximum number of normalized rectangles permitted in a single [`InpaintMask::NormalizedRects`].
pub const MAX_INPAINT_MASK_RECTS: usize = 128;

/// Maximum number of brush strokes permitted in a single [`InpaintMask::BrushStrokes`].
pub const MAX_INPAINT_BRUSH_STROKES: usize = 512;

/// Maximum number of control points permitted in a single [`InpaintBrushStroke`].
pub const MAX_INPAINT_STROKE_POINTS: usize = 2_048;

/// Maximum total control points permitted across all strokes in [`InpaintMask::BrushStrokes`].
pub const MAX_INPAINT_TOTAL_BRUSH_POINTS: usize = 8_192;

const MAX_INPAINT_CACHE_MASK_PATH_BYTES: usize = 512;
const MAX_TOOL_ID_BYTES: usize = 128;

/// Derived execution mode for an `inpaint_edit` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InpaintMode {
    /// Empty or omitted prompt: object removal / Magic Erase from surrounding context.
    Erase,
    /// Non-empty prompt: Generative Fill / guided inpainting within the masked region.
    Inpaint,
}

impl InpaintMode {
    /// Canonical lowercase wire/placeholder representation (`"erase"` or `"inpaint"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Erase => "erase",
            Self::Inpaint => "inpaint",
        }
    }
}

/// How the newly imported Smart Media result of an `inpaint_edit` job is applied to the Project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InpaintApplyMode {
    /// Only import the edited image as a new Smart Media asset without touching any Layer.
    #[default]
    ImportOnly,
    /// Atomically update the target Image Layer's `media_id` to the new asset while preserving `Transform2D`.
    ReplaceLayerAsset,
    /// Atomically insert a new Image Layer immediately above the target Layer with matching `Transform2D`.
    AddLayerAbove,
}

impl InpaintApplyMode {
    /// Canonical snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImportOnly => "import_only",
            Self::ReplaceLayerAsset => "replace_layer_asset",
            Self::AddLayerAbove => "add_layer_above",
        }
    }
}

/// Axis-aligned rectangle in normalized `[0.0, 1.0]` source-image UV space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedMaskRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedMaskRect {
    /// Validates finite `[0.0, 1.0]` coordinates with strictly positive area inside image bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            x,
            y,
            width,
            height,
        } = *self;
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return Err(ProtoError::InvalidField {
                field: "mask.rect",
                reason: "normalized mask rect coordinates must be finite",
            });
        }
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return Err(ProtoError::InvalidField {
                field: "mask.rect",
                reason: "normalized mask rect origin must be within [0.0, 1.0]",
            });
        }
        if width <= 0.0 || height <= 0.0 || width > 1.0 || height > 1.0 {
            return Err(ProtoError::InvalidField {
                field: "mask.rect",
                reason: "normalized mask rect width and height must be within (0.0, 1.0]",
            });
        }
        if f64::from(x) + f64::from(width) > 1.0 + 1e-6
            || f64::from(y) + f64::from(height) > 1.0 + 1e-6
        {
            return Err(ProtoError::InvalidField {
                field: "mask.rect",
                reason: "normalized mask rect extends beyond [0.0, 1.0] bounds",
            });
        }
        Ok(())
    }
}

/// A single point in normalized `[0.0, 1.0]` source-image UV space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedMaskPoint {
    pub x: f32,
    pub y: f32,
}

impl NormalizedMaskPoint {
    /// Validates finite `[0.0, 1.0]` coordinates.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self { x, y } = *self;
        if !x.is_finite() || !y.is_finite() {
            return Err(ProtoError::InvalidField {
                field: "mask.point",
                reason: "normalized mask point coordinates must be finite",
            });
        }
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return Err(ProtoError::InvalidField {
                field: "mask.point",
                reason: "normalized mask point coordinates must be within [0.0, 1.0]",
            });
        }
        Ok(())
    }
}

/// Polyline brush stroke with a normalized radius `(0.0, 1.0]` relative to `min(width, height)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InpaintBrushStroke {
    pub points: Vec<NormalizedMaskPoint>,
    pub radius: f32,
}

impl InpaintBrushStroke {
    /// Validates non-empty bounded point list and finite radius within `(0.0, 1.0]`.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self { points, radius } = self;
        if points.is_empty() {
            return Err(ProtoError::InvalidField {
                field: "mask.stroke.points",
                reason: "brush stroke must contain at least one point",
            });
        }
        if points.len() > MAX_INPAINT_STROKE_POINTS {
            return Err(ProtoError::InvalidField {
                field: "mask.stroke.points",
                reason: "brush stroke exceeds MAX_INPAINT_STROKE_POINTS",
            });
        }
        if !radius.is_finite() || *radius <= 0.0 || *radius > 1.0 {
            return Err(ProtoError::InvalidField {
                field: "mask.stroke.radius",
                reason: "brush stroke radius must be finite and within (0.0, 1.0]",
            });
        }
        for pt in points {
            pt.validate()?;
        }
        Ok(())
    }
}

/// Mask input describing the edit region (white = edit, black = preserve) for `inpaint_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InpaintMask {
    /// One or more normalized `[0.0, 1.0]` rectangles rasterized deterministically by `zondad`.
    NormalizedRects { rects: Vec<NormalizedMaskRect> },
    /// One or more normalized `[0.0, 1.0]` brush strokes rasterized deterministically by `zondad`.
    BrushStrokes { strokes: Vec<InpaintBrushStroke> },
    /// Pre-rendered grayscale/alpha mask PNG strictly under `<project>/.zonda/cache/`.
    CacheMaskPath { path: String },
}

impl InpaintMask {
    /// Validates mask structure, coordinate bounds, and cache-path safety.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::NormalizedRects { rects } => {
                if rects.is_empty() {
                    return Err(ProtoError::InvalidField {
                        field: "mask.rects",
                        reason: "normalized_rects mask must contain at least one rectangle",
                    });
                }
                if rects.len() > MAX_INPAINT_MASK_RECTS {
                    return Err(ProtoError::InvalidField {
                        field: "mask.rects",
                        reason: "normalized_rects mask exceeds MAX_INPAINT_MASK_RECTS",
                    });
                }
                for rect in rects {
                    rect.validate()?;
                }
                Ok(())
            }
            Self::BrushStrokes { strokes } => {
                if strokes.is_empty() {
                    return Err(ProtoError::InvalidField {
                        field: "mask.strokes",
                        reason: "brush_strokes mask must contain at least one stroke",
                    });
                }
                if strokes.len() > MAX_INPAINT_BRUSH_STROKES {
                    return Err(ProtoError::InvalidField {
                        field: "mask.strokes",
                        reason: "brush_strokes mask exceeds MAX_INPAINT_BRUSH_STROKES",
                    });
                }
                let mut total_points: usize = 0;
                for stroke in strokes {
                    stroke.validate()?;
                    total_points = total_points.saturating_add(stroke.points.len());
                    if total_points > MAX_INPAINT_TOTAL_BRUSH_POINTS {
                        return Err(ProtoError::InvalidField {
                            field: "mask.strokes",
                            reason: "brush_strokes total points exceed MAX_INPAINT_TOTAL_BRUSH_POINTS",
                        });
                    }
                }
                Ok(())
            }
            Self::CacheMaskPath { path } => validate_cache_mask_path(path),
        }
    }

    /// Coarse kind tag suitable for sanitized provenance metadata.
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::NormalizedRects { .. } => "normalized_rects",
            Self::BrushStrokes { .. } => "brush_strokes",
            Self::CacheMaskPath { .. } => "cache_mask_path",
        }
    }
}

fn validate_cache_mask_path(raw: &str) -> Result<(), ProtoError> {
    if raw.trim().is_empty() || raw.len() > MAX_INPAINT_CACHE_MASK_PATH_BYTES {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path cannot be empty or exceed maximum byte length",
        });
    }
    if raw != raw.trim() || raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path must be a safe project-relative path under .zonda/cache/",
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path cannot contain control characters",
        });
    }
    let expected_prefix = format!("{INTERNALS_DIR_NAME}/cache/");
    let Some(rest) = raw.strip_prefix(&expected_prefix) else {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path must reside strictly under .zonda/cache/",
        });
    };
    if rest.is_empty() {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path must name a PNG file inside .zonda/cache/",
        });
    }
    validate_no_traversal(Path::new(raw))?;

    let mut last_segment = "";
    for segment in rest.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with('.')
            || segment.contains(':')
        {
            return Err(ProtoError::InvalidField {
                field: "mask.path",
                reason: "cache mask path contains a forbidden path segment",
            });
        }
        last_segment = segment;
    }

    let lower = last_segment.to_ascii_lowercase();
    if !lower.ends_with(".png") || last_segment.len() <= 4 {
        return Err(ProtoError::InvalidField {
            field: "mask.path",
            reason: "cache mask path must point to a non-hidden .png file under .zonda/cache/",
        });
    }
    Ok(())
}

fn validate_inpaint_tool_id(id: &str) -> Result<(), ProtoError> {
    if id.is_empty() || id.len() > MAX_TOOL_ID_BYTES {
        return Err(ProtoError::InvalidField {
            field: "tool_id",
            reason: "tool_id must be 1..=128 ASCII characters",
        });
    }
    if id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        return Err(ProtoError::InvalidField {
            field: "tool_id",
            reason: "tool_id cannot start/end with '.' or contain '..'",
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ProtoError::InvalidField {
            field: "tool_id",
            reason: "tool_id may only contain ASCII letters, digits, '.', '_', or '-'",
        });
    }
    Ok(())
}

/// Typed request payload for executing an `inpaint_edit` (Magic Erase or Generative Fill) operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InpaintEditRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    pub mask: InpaintMask,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default)]
    pub apply_mode: InpaintApplyMode,
}

impl InpaintEditRequest {
    /// Returns the trimmed prompt when non-empty, or `None` when omitted or whitespace-only.
    pub fn normalized_prompt(&self) -> Option<&str> {
        let raw = self.prompt.as_deref()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    /// Derives [`InpaintMode::Erase`] for empty/omitted prompts and [`InpaintMode::Inpaint`] otherwise.
    pub fn effective_mode(&self) -> InpaintMode {
        if self.normalized_prompt().is_some() {
            InpaintMode::Inpaint
        } else {
            InpaintMode::Erase
        }
    }

    /// Validates target references, tool identifier, mask bounds, prompt bounds, and apply mode.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            asset_id,
            composition_id,
            page_id,
            layer_id,
            tool_id,
            mask,
            prompt,
            seed: _,
            apply_mode,
        } = self;

        if asset_id.is_none() && layer_id.is_none() {
            return Err(ProtoError::InvalidField {
                field: "asset_id",
                reason: "inpaint_edit requires either asset_id or layer_id",
            });
        }
        match apply_mode {
            InpaintApplyMode::ImportOnly => {}
            InpaintApplyMode::ReplaceLayerAsset | InpaintApplyMode::AddLayerAbove => {
                if layer_id.is_none() {
                    return Err(ProtoError::InvalidField {
                        field: "layer_id",
                        reason: "replace_layer_asset and add_layer_above require layer_id",
                    });
                }
            }
        }

        if let Some(id) = asset_id {
            validate_identifier(id, "asset_id")?;
        }
        if let Some(id) = composition_id {
            validate_identifier(id, "composition_id")?;
        }
        if let Some(id) = page_id {
            validate_identifier(id, "page_id")?;
        }
        if let Some(id) = layer_id {
            validate_identifier(id, "layer_id")?;
        }
        if let Some(id) = tool_id {
            validate_inpaint_tool_id(id)?;
        }

        mask.validate()?;

        if let Some(raw_prompt) = prompt {
            if raw_prompt.len() > MAX_INPAINT_PROMPT_BYTES {
                return Err(ProtoError::InvalidField {
                    field: "prompt",
                    reason: "prompt exceeds MAX_INPAINT_PROMPT_BYTES",
                });
            }
            if raw_prompt.contains('\0') {
                return Err(ProtoError::InvalidField {
                    field: "prompt",
                    reason: "prompt cannot contain NUL bytes",
                });
            }
        }

        Ok(())
    }
}

/// Structured summary of a submitted or completed `inpaint_edit` operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InpaintEditResult {
    pub job_id: String,
    pub tool_id: String,
    pub mode: InpaintMode,
    pub source_asset_id: String,
    pub apply_mode: InpaintApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_layer_id: Option<String>,
}
