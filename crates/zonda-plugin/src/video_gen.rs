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

/// Validates `video_gen` manifest templates, static dimensions/durations/aspect ratios,
/// and binary artifact output format. Called from [`MediaToolManifest::validate_with_policy`]
/// for all `MediaToolKind::VideoGen` manifests.
pub(crate) fn validate_video_gen_common_rules(
    manifest: &MediaToolManifest,
) -> Result<(), PluginError> {
    if manifest.output_format != MediaToolOutputFormat::BinaryArtifact {
        return Err(PluginError::InvalidField {
            field: "media_tool.output_format",
            reason: "video_gen manifest must declare output_format `binary_artifact`",
        });
    }

    match manifest.effective_backend() {
        MediaToolBackend::HttpAsync(cfg) => {
            validate_video_body_template(&cfg.submit.body_template, 0)?;
        }
        MediaToolBackend::Subprocess(cfg) => {
            for arg in &cfg.args_template {
                validate_video_placeholders_in_str(arg, "media_tool.backend.args_template")?;
            }
        }
    }

    Ok(())
}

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
    validate_video_gen_common_rules(manifest)?;

    match manifest.effective_backend() {
        MediaToolBackend::HttpAsync(cfg) => {
            validate_video_output_extension(
                &cfg.result.output_extension,
                "media_tool.backend.result.output_extension",
            )?;
        }
        MediaToolBackend::Subprocess(cfg) => {
            let Some(ext) = cfg.output_extension.as_deref() else {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.output_extension",
                    reason: "video_gen subprocess backend must declare output_extension (mp4, mov, or webm)",
                });
            };
            validate_video_output_extension(ext, "media_tool.backend.output_extension")?;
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
        if rest.get(..open_idx).is_some_and(|prefix| prefix.contains('}')) {
            return Err(PluginError::InvalidField {
                field,
                reason: "unmatched closing brace in video_gen template",
            });
        }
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
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen static width/height must be a positive bounded integer",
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
        Value::String(s) if s == "{duration_secs}" => Ok(()),
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen duration_secs must be an integer within 1..=60 or `{duration_secs}`",
        }),
    }
}

fn validate_static_video_aspect_ratio(value: &Value) -> Result<(), PluginError> {
    match value {
        Value::String(s) if s == "{aspect_ratio}" => Ok(()),
        Value::String(s) => validate_aspect_ratio(s).map_err(|_| PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen static aspect_ratio must use valid W:H format",
        }),
        _ => Err(PluginError::InvalidField {
            field: "media_tool.backend.submit.body_template",
            reason: "video_gen aspect_ratio must be a W:H string or `{aspect_ratio}`",
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::manifest::PLUGIN_MANIFEST_SCHEMA_VERSION;
    use crate::media_tool_general::{
        HttpAsyncBackendConfig, HttpMethod, HttpResultSpec, HttpSubmitSpec, SubprocessBackendConfig,
    };

    fn http_video_manifest(body_template: Value) -> MediaToolManifest {
        MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "test.video.http".to_string(),
            name: "Test Video HTTP".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                submit: HttpSubmitSpec {
                    url: "https://api.example.com/v1/videos".to_string(),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template,
                    job_id_path: None,
                },
                poll: None,
                result: HttpResultSpec {
                    result_url_path: Some("url".to_string()),
                    result_base64_path: None,
                    output_extension: "mp4".to_string(),
                },
                timeout_ms: 30_000,
                max_response_bytes: 1024 * 1024,
                max_download_bytes: 10 * 1024 * 1024,
            })),
        }
    }

    #[test]
    fn rejects_stray_closing_brace_before_placeholder_and_static_bound_bypasses() {
        // Stray leading `}` before `{prompt}` must be rejected.
        let stray = http_video_manifest(json!({ "prompt": "x } {prompt}" }));
        assert!(validate_video_gen_manifest(&stray, HttpEndpointPolicy::strict()).is_err());
        assert!(stray.validate_with_policy(HttpEndpointPolicy::strict()).is_err());

        // Static dimension/duration/aspect_ratio bypasses via interpolated strings must fail.
        for bad_body in [
            json!({ "prompt": "{prompt}", "width": "999999 {prompt}" }),
            json!({ "prompt": "{prompt}", "height": "${env:EVIL}" }),
            json!({ "prompt": "{prompt}", "duration_secs": "0 {prompt}" }),
            json!({ "prompt": "{prompt}", "duration_secs": "${env:EVIL}" }),
            json!({ "prompt": "{prompt}", "aspect_ratio": "0:0 {prompt}" }),
            json!({ "prompt": "{prompt}", "aspect_ratio": "${env:EVIL}" }),
        ] {
            let m = http_video_manifest(bad_body);
            assert!(
                validate_video_gen_manifest(&m, HttpEndpointPolicy::strict()).is_err(),
                "expected invalid static field to fail"
            );
            assert!(
                m.validate_with_policy(HttpEndpointPolicy::strict()).is_err(),
                "expected validate_with_policy to enforce video_gen template bounds"
            );
        }

        // Exact placeholders for duration_secs and aspect_ratio must still pass.
        let valid = http_video_manifest(json!({
            "prompt": "{prompt}",
            "width": 1280,
            "height": 720,
            "duration_secs": "{duration_secs}",
            "aspect_ratio": "{aspect_ratio}"
        }));
        assert!(validate_video_gen_manifest(&valid, HttpEndpointPolicy::strict()).is_ok());
    }

    #[test]
    fn subprocess_video_gen_requires_explicit_video_output_extension() {
        let missing_ext = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "test.video.sub".to_string(),
            name: "Test Video Subprocess".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: "mock-video-cli".to_string(),
                args_template: vec!["--out".to_string(), "{output_path}".to_string()],
                env: BTreeMap::new(),
                timeout_ms: 30_000,
                max_output_bytes: 1024 * 1024,
                output_extension: None,
            })),
        };
        assert!(validate_video_gen_manifest(&missing_ext, HttpEndpointPolicy::strict()).is_err());
    }
}
