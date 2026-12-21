use serde_json::Value;
use zonda_doc::MAX_CANVAS_DIMENSION;
use zonda_proto::{
    MAX_VIDEO_GEN_DURATION_SECS, MIN_VIDEO_GEN_DURATION_SECS, validate_aspect_ratio,
};

use crate::error::PluginError;
use crate::media_tool::{MediaToolKind, MediaToolManifest, MediaToolOutputFormat};
use crate::media_tool_general::{HttpEndpointPolicy, MediaToolBackend};

/// Canonical braced manifest placeholders supported by `MediaToolKind::VideoGen` backends.
pub const VIDEO_GEN_PLACEHOLDERS: [&str; 7] = [
    "{prompt}",
    "{reference_image_path}",
    "{end_frame_path}",
    "{aspect_ratio}",
    "{duration_secs}",
    "{seed}",
    "{output_path}",
];

/// Allowed video container output extensions for `MediaToolKind::VideoGen` manifests.
pub const ALLOWED_VIDEO_OUTPUT_EXTENSIONS: [&str; 3] = ["mp4", "mov", "webm"];

/// Validates a declarative `MediaToolKind::VideoGen` manifest against `policy`, enforcing
/// binary artifact output, allowed video container extensions (`mp4`/`mov`/`webm`), known
/// video generation placeholders, and bounded static dimensions/durations/aspect ratios.
pub fn validate_video_gen_manifest(
    manifest: &MediaToolManifest,
    policy: HttpEndpointPolicy,
) -> Result<(), PluginError> {
    manifest.validate_with_policy(policy)?;

    if manifest.kind != MediaToolKind::VideoGen {
        return Err(PluginError::InvalidField {
            field: "media_tool.kind",
            reason: "video_gen manifest must declare kind `video_gen`",
        });
    }
    if manifest.output_format != MediaToolOutputFormat::BinaryArtifact {
        return Err(PluginError::InvalidField {
            field: "media_tool.output_format",
            reason: "video_gen manifest must declare output_format `binary_artifact`",
        });
    }

    match manifest.effective_backend() {
        MediaToolBackend::HttpAsync(cfg) => {
            validate_video_output_extension(
                &cfg.result.output_extension,
                "media_tool.backend.result.output_extension",
            )?;
            validate_video_body_template(&cfg.submit.body_template, 0)?;
        }
        MediaToolBackend::Subprocess(cfg) => {
            if let Some(ext) = cfg.output_extension.as_deref() {
                validate_video_output_extension(ext, "media_tool.backend.output_extension")?;
            }
            for arg in &cfg.args_template {
                validate_video_placeholders_in_str(arg, "media_tool.backend.args_template")?;
            }
        }
    }

    Ok(())
}

fn validate_video_output_extension(ext: &str, field: &'static str) -> Result<(), PluginError> {
    let lower = ext.to_ascii_lowercase();
    if ALLOWED_VIDEO_OUTPUT_EXTENSIONS
        .iter()
        .any(|allowed| *allowed == lower)
    {
        Ok(())
    } else {
        Err(PluginError::InvalidField {
            field,
            reason: "video_gen output_extension must be one of: mp4, mov, webm",
        })
    }
}

fn validate_video_placeholders_in_str(s: &str, field: &'static str) -> Result<(), PluginError> {
    let mut rest = s;
    while let Some(open_idx) = rest.find('{') {
        let is_dollar_ref = open_idx > 0 && rest.as_bytes().get(open_idx - 1) == Some(&b'$');
        let after_open = rest.get(open_idx + 1..).unwrap_or("");
        let Some(close_rel) = after_open.find('}') else {
            return Err(PluginError::InvalidField {
                field,
                reason: "unclosed placeholder in video_gen template",
            });
        };
        if !is_dollar_ref {
            let token = rest
                .get(open_idx..open_idx + 1 + close_rel + 1)
                .unwrap_or("");
            if !VIDEO_GEN_PLACEHOLDERS.contains(&token) {
                return Err(PluginError::InvalidField {
                    field,
                    reason: "unsupported placeholder in video_gen manifest template",
                });
            }
        }
        rest = after_open.get(close_rel + 1..).unwrap_or("");
    }
    if rest.contains('}') {
        return Err(PluginError::InvalidField {
            field,
            reason: "unmatched closing brace in video_gen template",
        });
    }
    Ok(())
}

fn validate_video_body_template(value: &Value, depth: usize) -> Result<(), PluginError> {
    if depth > 32 {
        return Err(PluginError::NestingTooDeep { max_depth: 32 });
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) => {
            validate_video_placeholders_in_str(s, "media_tool.backend.submit.body_template")
        }
        Value::Array(items) => {
            for item in items {
                validate_video_body_template(item, depth + 1)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map {
                let key_lower = k.to_ascii_lowercase();
                match key_lower.as_str() {
                    "width" | "height" => validate_static_video_dimension(v)?,
                    "duration_secs" | "duration" => validate_static_video_duration(v)?,
                    "aspect_ratio" => validate_static_video_aspect_ratio(v)?,
                    _ => {}
                }
                validate_video_body_template(v, depth + 1)?;
            }
            Ok(())
        }
    }
}

fn validate_static_video_dimension(value: &Value) -> Result<(), PluginError> {
    match value {
        Value::Number(num) => {
            let Some(val) = num.as_i64() else {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "video_gen static width/height must be an integer",
                });
            };
            if val <= 0 || val > i64::from(MAX_CANVAS_DIMENSION) {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "video_gen static width/height must be within 1..=MAX_CANVAS_DIMENSION",
                });
            }
            Ok(())
        }
        Value::String(s) if s.contains('{') => Ok(()),
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen width/height must be a positive bounded integer or placeholder",
        }),
    }
}

fn validate_static_video_duration(value: &Value) -> Result<(), PluginError> {
    match value {
        Value::Number(num) => {
            let Some(val) = num.as_i64() else {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "video_gen static duration_secs must be an integer",
                });
            };
            if val < i64::from(MIN_VIDEO_GEN_DURATION_SECS)
                || val > i64::from(MAX_VIDEO_GEN_DURATION_SECS)
            {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "video_gen static duration_secs must be within 1..=60",
                });
            }
            Ok(())
        }
        Value::String(s) if s.contains('{') => Ok(()),
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen duration_secs must be an integer within 1..=60 or placeholder",
        }),
    }
}

fn validate_static_video_aspect_ratio(value: &Value) -> Result<(), PluginError> {
    match value {
        Value::String(s) if s.contains('{') => Ok(()),
        Value::String(s) => validate_aspect_ratio(s).map_err(|_| PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen static aspect_ratio must use valid W:H format",
        }),
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen aspect_ratio must be a W:H string or placeholder",
        }),
    }
}
