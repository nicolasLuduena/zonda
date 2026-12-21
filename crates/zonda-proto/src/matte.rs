use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    ASSETS_DIR_NAME, MAX_CANVAS_DIMENSION, validate_identifier, validate_no_traversal,
};

use crate::bounds::{ProtoParseLimits, decode_bounded_json};
use crate::error::ProtoError;

/// How a completed `matte_segment` cutout asset should be applied to the Project document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatteApplyMode {
    /// Import the RGBA cutout PNG as a new Smart Media asset under `<project>/assets/` only.
    #[default]
    ImportOnly,
    /// Atomically swap the target Image Layer's `media_id` to the new cutout while preserving `Transform2D`.
    ReplaceLayerAsset,
    /// Atomically insert a new cutout Image Layer directly above the target Layer preserving `Transform2D`.
    AddLayerAbove,
}

/// Optional normalized foreground subject hint in `[0.0, 1.0]` image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatteForegroundHint {
    /// Normalized foreground seed point `(x, y)` in `[0.0, 1.0]`.
    Point { x: f64, y: f64 },
    /// Normalized foreground bounding box with origin `(x, y)` in `[0.0, 1.0]`, positive size,
    /// and `x + width <= 1.0`, `y + height <= 1.0`.
    Box {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
}

impl MatteForegroundHint {
    /// Validates finite normalized bounds for this foreground hint.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match *self {
            Self::Point { x, y } => {
                validate_unit_coord(x, "foreground_hint.x")?;
                validate_unit_coord(y, "foreground_hint.y")?;
                Ok(())
            }
            Self::Box {
                x,
                y,
                width,
                height,
            } => {
                validate_unit_coord(x, "foreground_hint.x")?;
                validate_unit_coord(y, "foreground_hint.y")?;
                if !width.is_finite() || width <= 0.0 || width > 1.0 {
                    return Err(ProtoError::InvalidField {
                        field: "foreground_hint.width",
                        reason: "width must be finite and within (0.0, 1.0]",
                    });
                }
                if !height.is_finite() || height <= 0.0 || height > 1.0 {
                    return Err(ProtoError::InvalidField {
                        field: "foreground_hint.height",
                        reason: "height must be finite and within (0.0, 1.0]",
                    });
                }
                if width > 1.0 - x || x > 1.0 - width {
                    return Err(ProtoError::InvalidField {
                        field: "foreground_hint.width",
                        reason: "x + width must not exceed 1.0",
                    });
                }
                if height > 1.0 - y || y > 1.0 - height {
                    return Err(ProtoError::InvalidField {
                        field: "foreground_hint.height",
                        reason: "y + height must not exceed 1.0",
                    });
                }
                Ok(())
            }
        }
    }
}

fn validate_unit_coord(value: f64, field: &'static str) -> Result<(), ProtoError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(ProtoError::InvalidField {
            field,
            reason: "normalized coordinate must be finite and within [0.0, 1.0]",
        });
    }
    Ok(())
}

fn validate_matte_identifier(id: &str, field: &'static str) -> Result<(), ProtoError> {
    validate_identifier(id, field)?;
    if id.contains("..") {
        return Err(ProtoError::InvalidField {
            field,
            reason: "identifier cannot contain parent-directory traversal segments",
        });
    }
    Ok(())
}

fn validate_cutout_relative_path(path: &str) -> Result<(), ProtoError> {
    if path.trim().is_empty()
        || path.contains('\0')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(ProtoError::InvalidField {
            field: "matte_segment_result.relative_path",
            reason: "relative_path must be a non-empty POSIX path without NUL or control chars",
        });
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return Err(ProtoError::InvalidField {
            field: "matte_segment_result.relative_path",
            reason: "relative_path must be project-relative under assets/",
        });
    }
    validate_no_traversal(p)?;
    let expected_prefix = format!("{ASSETS_DIR_NAME}/");
    let Some(rest) = path.strip_prefix(&expected_prefix) else {
        return Err(ProtoError::InvalidField {
            field: "matte_segment_result.relative_path",
            reason: "relative_path must live under assets/",
        });
    };
    if rest.trim().is_empty()
        || rest.starts_with('/')
        || rest.ends_with('/')
        || rest.contains("//")
        || rest
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ProtoError::InvalidField {
            field: "matte_segment_result.relative_path",
            reason: "relative_path must contain only normal path segments under assets/",
        });
    }
    let mut component_count = 0usize;
    for comp in p.components() {
        match comp {
            Component::Normal(_) => {
                component_count = component_count.saturating_add(1);
            }
            Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ProtoError::InvalidField {
                    field: "matte_segment_result.relative_path",
                    reason: "relative_path must contain only normal path segments under assets/",
                });
            }
        }
    }
    if component_count < 2 {
        return Err(ProtoError::InvalidField {
            field: "matte_segment_result.relative_path",
            reason: "relative_path must name a file under assets/",
        });
    }
    Ok(())
}

/// Typed request parameters for running a `matte_segment` background removal Media Tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatteSegmentRequest {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_hint: Option<MatteForegroundHint>,
    #[serde(default)]
    pub apply_mode: MatteApplyMode,
}

impl MatteSegmentRequest {
    /// Parses and validates an untrusted UTF-8 JSON payload under default protocol size and depth bounds.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        let parsed: Self = decode_bounded_json(bytes, ProtoParseLimits::default())?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Validates all fields, target constraints, and optional foreground hint bounds.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            asset_id,
            composition_id,
            page_id,
            layer_id,
            tool_id,
            foreground_hint,
            apply_mode,
        } = self;

        if asset_id.is_none() && layer_id.is_none() {
            return Err(ProtoError::InvalidField {
                field: "matte_segment.target",
                reason: "at least one of asset_id or layer_id must be specified",
            });
        }

        if let Some(id) = asset_id {
            validate_matte_identifier(id, "matte_segment.asset_id")?;
        }
        if let Some(id) = composition_id {
            validate_matte_identifier(id, "matte_segment.composition_id")?;
        }
        if let Some(id) = page_id {
            validate_matte_identifier(id, "matte_segment.page_id")?;
        }
        if let Some(id) = layer_id {
            validate_matte_identifier(id, "matte_segment.layer_id")?;
        }
        if let Some(id) = tool_id {
            validate_matte_identifier(id, "matte_segment.tool_id")?;
        }

        if let Some(hint) = foreground_hint {
            hint.validate()?;
        }

        match apply_mode {
            MatteApplyMode::ImportOnly => {}
            MatteApplyMode::ReplaceLayerAsset | MatteApplyMode::AddLayerAbove => {
                if layer_id.is_none() {
                    return Err(ProtoError::InvalidField {
                        field: "matte_segment.layer_id",
                        reason: "layer_id is required for replace_layer_asset and add_layer_above modes",
                    });
                }
            }
        }

        Ok(())
    }
}

/// Structured result returned after a `matte_segment` cutout completes and commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatteSegmentResult {
    pub job_id: String,
    pub tool_id: String,
    pub source_asset_id: String,
    pub output_asset_id: String,
    pub relative_path: String,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
    pub apply_mode: MatteApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

impl MatteSegmentResult {
    /// Validates all identifiers, asset path, dimensions, digest, and apply-mode invariants.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            job_id,
            tool_id,
            source_asset_id,
            output_asset_id,
            relative_path,
            width,
            height,
            sha256,
            apply_mode,
            composition_id,
            page_id,
            target_layer_id,
            created_layer_id,
            revision: _,
        } = self;

        validate_matte_identifier(job_id, "matte_segment_result.job_id")?;
        validate_matte_identifier(tool_id, "matte_segment_result.tool_id")?;
        validate_matte_identifier(source_asset_id, "matte_segment_result.source_asset_id")?;
        validate_matte_identifier(output_asset_id, "matte_segment_result.output_asset_id")?;
        validate_cutout_relative_path(relative_path)?;

        if *width == 0
            || *height == 0
            || *width > MAX_CANVAS_DIMENSION
            || *height > MAX_CANVAS_DIMENSION
        {
            return Err(ProtoError::InvalidField {
                field: "matte_segment_result.dimensions",
                reason: "cutout dimensions must be within 1..=MAX_CANVAS_DIMENSION",
            });
        }

        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ProtoError::InvalidField {
                field: "matte_segment_result.sha256",
                reason: "sha256 must be a 64-character lowercase hex digest",
            });
        }

        if let Some(id) = composition_id {
            validate_matte_identifier(id, "matte_segment_result.composition_id")?;
        }
        if let Some(id) = page_id {
            validate_matte_identifier(id, "matte_segment_result.page_id")?;
        }
        if let Some(id) = target_layer_id {
            validate_matte_identifier(id, "matte_segment_result.target_layer_id")?;
        }
        if let Some(id) = created_layer_id {
            validate_matte_identifier(id, "matte_segment_result.created_layer_id")?;
        }

        match apply_mode {
            MatteApplyMode::ImportOnly => {}
            MatteApplyMode::ReplaceLayerAsset => {
                if target_layer_id.is_none() {
                    return Err(ProtoError::InvalidField {
                        field: "matte_segment_result.target_layer_id",
                        reason: "replace_layer_asset result requires target_layer_id",
                    });
                }
            }
            MatteApplyMode::AddLayerAbove => {
                if target_layer_id.is_none() {
                    return Err(ProtoError::InvalidField {
                        field: "matte_segment_result.target_layer_id",
                        reason: "add_layer_above result requires target_layer_id",
                    });
                }
                if created_layer_id.is_none() {
                    return Err(ProtoError::InvalidField {
                        field: "matte_segment_result.created_layer_id",
                        reason: "add_layer_above result requires created_layer_id",
                    });
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_hint_rejects_ulp_overflow_at_unit_boundary() {
        let edge_x = MatteForegroundHint::Box {
            x: 1.0,
            y: 0.0,
            width: 1e-17,
            height: 0.5,
        };
        assert!(edge_x.validate().is_err());

        let edge_y = MatteForegroundHint::Box {
            x: 0.0,
            y: 1.0,
            width: 0.5,
            height: 1e-17,
        };
        assert!(edge_y.validate().is_err());

        let sym_x = MatteForegroundHint::Box {
            x: 1e-17,
            y: 0.0,
            width: 1.0,
            height: 0.5,
        };
        assert!(sym_x.validate().is_err());

        let sym_y = MatteForegroundHint::Box {
            x: 0.0,
            y: 1e-17,
            width: 0.5,
            height: 1.0,
        };
        assert!(sym_y.validate().is_err());

        let full_frame = MatteForegroundHint::Box {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        assert!(full_frame.validate().is_ok());
    }

    #[test]
    fn result_relative_path_rejects_curdir_and_trailing_slash() {
        for bad in ["assets/.", "assets/./cutout.png", "assets/dir/", "assets//a.png"] {
            let res = MatteSegmentResult {
                job_id: "media-job-1".to_string(),
                tool_id: "tool.matte".to_string(),
                source_asset_id: "media-1".to_string(),
                output_asset_id: "media-2".to_string(),
                relative_path: bad.to_string(),
                width: 16,
                height: 16,
                sha256: "a".repeat(64),
                apply_mode: MatteApplyMode::ImportOnly,
                composition_id: None,
                page_id: None,
                target_layer_id: None,
                created_layer_id: None,
                revision: Some(1),
            };
            assert!(
                res.validate().is_err(),
                "relative_path `{bad}` must fail validation"
            );
        }
    }
}
