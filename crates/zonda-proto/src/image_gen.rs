use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use zonda_doc::{MAX_CANVAS_DIMENSION, validate_identifier, validate_label};

use crate::error::ProtoError;

/// Maximum UTF-8 byte length allowed for an `image_gen` text prompt (8 KiB).
pub const MAX_IMAGE_GEN_PROMPT_BYTES: usize = 8 * 1024;

/// Maximum UTF-8 byte length allowed for an optional `image_gen` negative prompt (4 KiB).
pub const MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES: usize = 4 * 1024;

/// Maximum number of read-only Smart Media reference assets attached to a single `image_gen` request.
pub const MAX_IMAGE_GEN_REFERENCE_ASSETS: usize = 8;

/// Maximum ASCII byte length allowed for an `image_gen` aspect ratio specifier (for example `"16:9"`).
pub const MAX_IMAGE_GEN_ASPECT_RATIO_BYTES: usize = 32;

/// Maximum UTF-8 byte length allowed for an optional placed layer name.
pub const MAX_IMAGE_GEN_LAYER_NAME_BYTES: usize = 256;

const MAX_TOOL_ID_BYTES: usize = 128;

/// Optional target Deliverable Page where a generated image is placed as an undoable Image Layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageGenPlacement {
    pub deliverable_id: String,
    #[serde(default)]
    pub page_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_name: Option<String>,
}

impl ImageGenPlacement {
    /// Validates static field invariants for [`ImageGenPlacement`].
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            deliverable_id,
            page_index,
            layer_name,
        } = self;
        let _ = page_index;

        validate_identifier(deliverable_id, "placement.deliverable_id")?;
        if deliverable_id.contains("..") {
            return Err(ProtoError::InvalidField {
                field: "placement.deliverable_id",
                reason: "deliverable_id cannot contain path traversal segments",
            });
        }
        if let Some(name) = layer_name {
            validate_label(name, "placement.layer_name")?;
            if name.len() > MAX_IMAGE_GEN_LAYER_NAME_BYTES {
                return Err(ProtoError::InvalidField {
                    field: "placement.layer_name",
                    reason: "layer_name exceeds MAX_IMAGE_GEN_LAYER_NAME_BYTES",
                });
            }
            if name.chars().any(char::is_control) {
                return Err(ProtoError::InvalidField {
                    field: "placement.layer_name",
                    reason: "layer_name cannot contain control characters",
                });
            }
        }
        Ok(())
    }
}

/// Typed request contract for executing an `image_gen` Media Tool capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageGenRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<ImageGenPlacement>,
}

impl ImageGenRequest {
    /// Validates all prompt, dimension, aspect ratio, reference asset, and placement bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            tool_id,
            prompt,
            negative_prompt,
            width,
            height,
            aspect_ratio,
            seed,
            reference_asset_ids,
            placement,
        } = self;
        let _ = seed;

        if let Some(tid) = tool_id {
            validate_image_gen_tool_id(tid)?;
        }

        if prompt.trim().is_empty() {
            return Err(ProtoError::InvalidField {
                field: "image_gen.prompt",
                reason: "prompt cannot be empty or whitespace",
            });
        }
        if prompt.len() > MAX_IMAGE_GEN_PROMPT_BYTES {
            return Err(ProtoError::InvalidField {
                field: "image_gen.prompt",
                reason: "prompt exceeds MAX_IMAGE_GEN_PROMPT_BYTES",
            });
        }
        if prompt.contains('\0') {
            return Err(ProtoError::InvalidField {
                field: "image_gen.prompt",
                reason: "prompt cannot contain NUL bytes",
            });
        }

        if let Some(neg) = negative_prompt {
            if neg.len() > MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES {
                return Err(ProtoError::InvalidField {
                    field: "image_gen.negative_prompt",
                    reason: "negative_prompt exceeds MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES",
                });
            }
            if neg.contains('\0') {
                return Err(ProtoError::InvalidField {
                    field: "image_gen.negative_prompt",
                    reason: "negative_prompt cannot contain NUL bytes",
                });
            }
        }

        match (*width, *height) {
            (None, None) => {}
            (Some(w), Some(h)) => {
                if w == 0 || h == 0 || w > MAX_CANVAS_DIMENSION || h > MAX_CANVAS_DIMENSION {
                    return Err(ProtoError::InvalidField {
                        field: "image_gen.dimensions",
                        reason: "width and height must be within 1..=MAX_CANVAS_DIMENSION",
                    });
                }
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(ProtoError::InvalidField {
                    field: "image_gen.dimensions",
                    reason: "width and height must both be provided when specifying pixel dimensions",
                });
            }
        }

        if let Some(ratio) = aspect_ratio {
            validate_aspect_ratio(ratio)?;
        }

        if reference_asset_ids.len() > MAX_IMAGE_GEN_REFERENCE_ASSETS {
            return Err(ProtoError::InvalidField {
                field: "image_gen.reference_asset_ids",
                reason: "reference_asset_ids exceeds MAX_IMAGE_GEN_REFERENCE_ASSETS",
            });
        }
        let mut seen_refs = BTreeSet::new();
        for asset_id in reference_asset_ids {
            validate_identifier(asset_id, "image_gen.reference_asset_ids")?;
            if asset_id.contains("..") {
                return Err(ProtoError::InvalidField {
                    field: "image_gen.reference_asset_ids",
                    reason: "reference asset id cannot contain path traversal segments",
                });
            }
            if !seen_refs.insert(asset_id.as_str()) {
                return Err(ProtoError::InvalidField {
                    field: "image_gen.reference_asset_ids",
                    reason: "duplicate reference asset id",
                });
            }
        }

        if let Some(target) = placement {
            target.validate()?;
        }

        Ok(())
    }
}

/// Structured result returned after an `image_gen` Media Tool produces, validates, imports,
/// and optionally places a generated raster image onto a Deliverable Page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageGenResult {
    pub job_id: String,
    pub tool_id: String,
    pub asset_id: String,
    pub relative_path: String,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

fn validate_image_gen_tool_id(id: &str) -> Result<(), ProtoError> {
    if id.is_empty() || id.len() > MAX_TOOL_ID_BYTES {
        return Err(ProtoError::InvalidField {
            field: "image_gen.tool_id",
            reason: "tool_id must be between 1 and 128 ASCII characters",
        });
    }
    if id == "." || id == ".." || id.contains("..") {
        return Err(ProtoError::InvalidField {
            field: "image_gen.tool_id",
            reason: "tool_id cannot contain relative path segments",
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(ProtoError::InvalidField {
            field: "image_gen.tool_id",
            reason: "tool_id must contain only ASCII letters, digits, '.', '-', or '_'",
        });
    }
    Ok(())
}

fn validate_aspect_ratio(ratio: &str) -> Result<(), ProtoError> {
    if ratio.is_empty() || ratio.len() > MAX_IMAGE_GEN_ASPECT_RATIO_BYTES {
        return Err(ProtoError::InvalidField {
            field: "image_gen.aspect_ratio",
            reason: "aspect_ratio must be non-empty and within MAX_IMAGE_GEN_ASPECT_RATIO_BYTES",
        });
    }
    if ratio.contains('\0') {
        return Err(ProtoError::InvalidField {
            field: "image_gen.aspect_ratio",
            reason: "aspect_ratio cannot contain NUL bytes",
        });
    }
    let Some((w_str, h_str)) = ratio.split_once(':') else {
        return Err(ProtoError::InvalidField {
            field: "image_gen.aspect_ratio",
            reason: "aspect_ratio must use positive integer W:H format (for example `16:9`)",
        });
    };
    if w_str.is_empty()
        || h_str.is_empty()
        || h_str.contains(':')
        || !w_str.bytes().all(|b| b.is_ascii_digit())
        || !h_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ProtoError::InvalidField {
            field: "image_gen.aspect_ratio",
            reason: "aspect_ratio must contain strictly positive ASCII integers separated by `:`",
        });
    }
    let w: u32 = w_str.parse().map_err(|_| ProtoError::InvalidField {
        field: "image_gen.aspect_ratio",
        reason: "aspect_ratio width numerator is out of range",
    })?;
    let h: u32 = h_str.parse().map_err(|_| ProtoError::InvalidField {
        field: "image_gen.aspect_ratio",
        reason: "aspect_ratio height denominator is out of range",
    })?;
    if w == 0 || h == 0 || w > MAX_CANVAS_DIMENSION || h > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field: "image_gen.aspect_ratio",
            reason: "aspect_ratio components must be within 1..=MAX_CANVAS_DIMENSION",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_layer_name_enforces_byte_bound_and_rejects_control_chars() {
        let valid = ImageGenPlacement {
            deliverable_id: "deliv-1".to_string(),
            page_index: 0,
            layer_name: Some("a".repeat(MAX_IMAGE_GEN_LAYER_NAME_BYTES)),
        };
        assert!(valid.validate().is_ok());

        let too_long = ImageGenPlacement {
            deliverable_id: "deliv-1".to_string(),
            page_index: 0,
            layer_name: Some("a".repeat(MAX_IMAGE_GEN_LAYER_NAME_BYTES + 1)),
        };
        assert!(too_long.validate().is_err());

        let with_ctrl = ImageGenPlacement {
            deliverable_id: "deliv-1".to_string(),
            page_index: 0,
            layer_name: Some("Hero\nInjected".to_string()),
        };
        assert!(with_ctrl.validate().is_err());
    }
}
