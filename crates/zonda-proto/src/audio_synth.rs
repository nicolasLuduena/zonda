use std::path::Path;

use serde::{Deserialize, Serialize};
use zonda_doc::{
    ASSETS_DIR_NAME, validate_bcp47_language_tag, validate_copy_doc_path, validate_identifier,
    validate_no_traversal,
};
use zonda_time::Ticks;

use crate::bounds::{ProtoParseLimits, decode_bounded_json};
use crate::error::ProtoError;

/// Maximum UTF-8 byte length accepted for inline voiceover synthesis text (64 KiB).
pub const MAX_AUDIO_SYNTH_TEXT_BYTES: usize = 64 * 1024;

/// Maximum UTF-8 byte length accepted for an optional `voice_id` parameter.
pub const MAX_AUDIO_SYNTH_VOICE_ID_BYTES: usize = 128;

/// Minimum allowed playback/speech speed multiplier for voiceover synthesis.
pub const MIN_AUDIO_SYNTH_SPEED: f32 = 0.25;

/// Maximum allowed playback/speech speed multiplier for voiceover synthesis.
pub const MAX_AUDIO_SYNTH_SPEED: f32 = 4.0;

/// Typed request parameters for the `audio_synth` voiceover & TTS Media Tool capability.
///
/// Exactly one of `text` (bounded inline UTF-8) or `copy_doc_path` (canonical `docs/*.md` path)
/// must be provided. Language tags are validated as generic BCP-47 strings without hardcoding a
/// fixed language set. Optional timeline placement fields (`deliverable_id`, `track_id`,
/// `timeline_start_ticks`) use exact integer `zonda-time` ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSynthRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_doc_path: Option<String>,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_start_ticks: Option<Ticks>,
}

impl AudioSynthRequest {
    /// Validates all request invariants, mutual exclusivity, generic BCP-47 language tag,
    /// bounded UTF-8 text, canonical `docs/` Copy Doc path, bounded speed, and exact-tick
    /// timeline placement rules.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            text,
            copy_doc_path,
            language,
            tool_id,
            voice_id,
            speed,
            deliverable_id,
            track_id,
            timeline_start_ticks,
        } = self;

        match (text, copy_doc_path) {
            (Some(raw_text), None) => {
                if raw_text.trim().is_empty() {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.text",
                        reason: "text cannot be empty or whitespace",
                    });
                }
                if raw_text.contains('\0') {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.text",
                        reason: "text cannot contain NUL bytes",
                    });
                }
                if raw_text.len() > MAX_AUDIO_SYNTH_TEXT_BYTES {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.text",
                        reason: "text exceeds MAX_AUDIO_SYNTH_TEXT_BYTES",
                    });
                }
            }
            (None, Some(rel_path)) => {
                let _ = validate_copy_doc_path(rel_path)?;
            }
            (None, None) => {
                return Err(ProtoError::InvalidField {
                    field: "audio_synth.text",
                    reason: "exactly one of `text` or `copy_doc_path` is required",
                });
            }
            (Some(_), Some(_)) => {
                return Err(ProtoError::InvalidField {
                    field: "audio_synth.text",
                    reason: "`text` and `copy_doc_path` are mutually exclusive",
                });
            }
        }

        validate_bcp47_language_tag(language)?;

        if let Some(tid) = tool_id {
            validate_identifier(tid, "audio_synth.tool_id")?;
            if tid.contains("..") {
                return Err(ProtoError::InvalidField {
                    field: "audio_synth.tool_id",
                    reason: "tool_id cannot contain relative traversal segments",
                });
            }
        }

        if let Some(vid) = voice_id {
            validate_voice_id(vid)?;
        }

        if let Some(spd) = speed
            && (!spd.is_finite() || !(MIN_AUDIO_SYNTH_SPEED..=MAX_AUDIO_SYNTH_SPEED).contains(spd))
        {
            return Err(ProtoError::InvalidField {
                field: "audio_synth.speed",
                reason: "speed must be finite and within [MIN_AUDIO_SYNTH_SPEED, MAX_AUDIO_SYNTH_SPEED]",
            });
        }

        match deliverable_id {
            Some(deliv_id) => {
                validate_identifier(deliv_id, "audio_synth.deliverable_id")?;
                if deliv_id.contains("..") {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.deliverable_id",
                        reason: "deliverable_id cannot contain relative traversal segments",
                    });
                }
                if let Some(tid) = track_id {
                    validate_identifier(tid, "audio_synth.track_id")?;
                    if tid.contains("..") {
                        return Err(ProtoError::InvalidField {
                            field: "audio_synth.track_id",
                            reason: "track_id cannot contain relative traversal segments",
                        });
                    }
                }
                if let Some(start) = timeline_start_ticks
                    && *start < Ticks::ZERO
                {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.timeline_start_ticks",
                        reason: "timeline_start_ticks cannot be negative",
                    });
                }
            }
            None => {
                if track_id.is_some() {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.track_id",
                        reason: "track_id requires deliverable_id",
                    });
                }
                if timeline_start_ticks.is_some() {
                    return Err(ProtoError::InvalidField {
                        field: "audio_synth.timeline_start_ticks",
                        reason: "timeline_start_ticks requires deliverable_id",
                    });
                }
            }
        }

        Ok(())
    }

    /// Decodes and validates an untrusted JSON byte slice using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Decodes and validates an untrusted JSON byte slice with explicit pre-decode resource bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let req: Self = decode_bounded_json(bytes, limits)?;
        req.validate()?;
        Ok(req)
    }

    /// Decodes and validates an untrusted UTF-8 JSON string using [`ProtoParseLimits::default`].
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

fn validate_voice_id(voice_id: &str) -> Result<(), ProtoError> {
    if voice_id.trim().is_empty() {
        return Err(ProtoError::InvalidField {
            field: "audio_synth.voice_id",
            reason: "voice_id cannot be empty or whitespace",
        });
    }
    if voice_id.len() > MAX_AUDIO_SYNTH_VOICE_ID_BYTES {
        return Err(ProtoError::InvalidField {
            field: "audio_synth.voice_id",
            reason: "voice_id exceeds MAX_AUDIO_SYNTH_VOICE_ID_BYTES",
        });
    }
    if voice_id.contains('\0') || voice_id.chars().any(char::is_control) {
        return Err(ProtoError::InvalidField {
            field: "audio_synth.voice_id",
            reason: "voice_id cannot contain NUL or control characters",
        });
    }
    if voice_id.trim() == "."
        || voice_id.contains('/')
        || voice_id.contains('\\')
        || voice_id.contains("..")
    {
        return Err(ProtoError::InvalidField {
            field: "audio_synth.voice_id",
            reason: "voice_id cannot contain path separators or traversal segments",
        });
    }
    if voice_id.contains("${") {
        return Err(ProtoError::InvalidField {
            field: "audio_synth.voice_id",
            reason: "voice_id cannot contain secret or environment variable template references",
        });
    }
    Ok(())
}

/// Typed result returned after synthesizing voiceover audio, probing its exact duration in
/// `zonda-time::Ticks`, importing it non-destructively into `<project>/assets/`, and optionally
/// placing an audio Clip onto a timed Composition's audio Track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSynthResult {
    pub job_id: String,
    pub tool_id: String,
    pub asset_id: String,
    pub relative_path: String,
    pub duration_ticks: Ticks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_id: Option<String>,
}

impl AudioSynthResult {
    /// Validates result identifiers, non-traversal project asset path, positive exact tick
    /// duration, and optional timeline placement fields.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            job_id,
            tool_id,
            asset_id,
            relative_path,
            duration_ticks,
            deliverable_id,
            composition_id,
            track_id,
            clip_id,
        } = self;

        validate_identifier(job_id, "audio_synth_result.job_id")?;
        validate_identifier(tool_id, "audio_synth_result.tool_id")?;
        validate_identifier(asset_id, "audio_synth_result.asset_id")?;

        if relative_path.trim().is_empty()
            || relative_path.contains('\0')
            || relative_path.contains('\\')
            || relative_path.starts_with('/')
        {
            return Err(ProtoError::InvalidField {
                field: "audio_synth_result.relative_path",
                reason: "relative_path must be a safe project-relative asset path",
            });
        }
        validate_no_traversal(Path::new(relative_path))?;
        let assets_prefix = format!("{ASSETS_DIR_NAME}/");
        if !relative_path.starts_with(&assets_prefix) || relative_path.len() <= assets_prefix.len()
        {
            return Err(ProtoError::InvalidField {
                field: "audio_synth_result.relative_path",
                reason: "relative_path must reside inside assets/",
            });
        }

        if *duration_ticks <= Ticks::ZERO {
            return Err(ProtoError::InvalidField {
                field: "audio_synth_result.duration_ticks",
                reason: "duration_ticks must be strictly positive",
            });
        }

        if let Some(id) = deliverable_id {
            validate_identifier(id, "audio_synth_result.deliverable_id")?;
        }
        if let Some(id) = composition_id {
            validate_identifier(id, "audio_synth_result.composition_id")?;
        }
        if let Some(id) = track_id {
            validate_identifier(id, "audio_synth_result.track_id")?;
        }
        if let Some(id) = clip_id {
            validate_identifier(id, "audio_synth_result.clip_id")?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_id_rejects_single_dot_and_template_refs() {
        for bad in [".", " . ", "..", "a/b", "${secret:tts_key}"] {
            let req = AudioSynthRequest {
                text: Some("Hello world".to_string()),
                copy_doc_path: None,
                language: "en".to_string(),
                tool_id: None,
                voice_id: Some(bad.to_string()),
                speed: None,
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            };
            assert!(
                req.validate().is_err(),
                "voice_id `{bad}` must be rejected"
            );
        }
    }
}
