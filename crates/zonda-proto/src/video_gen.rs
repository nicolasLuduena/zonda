use std::path::Path;

use serde::{Deserialize, Serialize};
use zonda_doc::{
    MAX_CANVAS_DIMENSION, validate_identifier, validate_no_traversal,
};
use zonda_time::{FrameRate, Ticks};

use crate::error::ProtoError;

/// Maximum UTF-8 byte length permitted for a [`VideoGenRequest::prompt`].
pub const MAX_VIDEO_GEN_PROMPT_BYTES: usize = 4_096;

/// Minimum allowed video duration in seconds for [`VideoGenRequest::duration_secs`].
pub const MIN_VIDEO_GEN_DURATION_SECS: i32 = 1;

/// Maximum allowed video duration in seconds for [`VideoGenRequest::duration_secs`].
pub const MAX_VIDEO_GEN_DURATION_SECS: i32 = 60;

/// Maximum UTF-8 byte length permitted for [`VideoGenRequest::aspect_ratio`].
pub const MAX_VIDEO_GEN_ASPECT_RATIO_BYTES: usize = 32;

/// Typed request parameters for invoking a `video_gen` Media Tool capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoGenRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_frame_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_start_ticks: Option<Ticks>,
}

impl VideoGenRequest {
    /// Validates all request bounds, identifiers, aspect ratio syntax, duration limits,
    /// and non-negative exact `zonda-time` placement ticks.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            tool_id,
            prompt,
            reference_image_asset_id,
            end_frame_asset_id,
            aspect_ratio,
            duration_secs,
            seed: _,
            deliverable_id,
            track_id,
            timeline_start_ticks,
        } = self;

        if let Some(id) = tool_id {
            validate_identifier(id, "video_gen.tool_id")?;
        }
        if prompt.trim().is_empty() {
            return Err(ProtoError::InvalidField {
                field: "video_gen.prompt",
                reason: "prompt cannot be empty or whitespace",
            });
        }
        if prompt.len() > MAX_VIDEO_GEN_PROMPT_BYTES {
            return Err(ProtoError::InvalidField {
                field: "video_gen.prompt",
                reason: "prompt exceeds MAX_VIDEO_GEN_PROMPT_BYTES (4096 bytes)",
            });
        }
        if prompt.contains('\0') {
            return Err(ProtoError::InvalidField {
                field: "video_gen.prompt",
                reason: "prompt cannot contain NUL bytes",
            });
        }

        if let Some(id) = reference_image_asset_id {
            validate_identifier(id, "video_gen.reference_image_asset_id")?;
        }
        if let Some(id) = end_frame_asset_id {
            validate_identifier(id, "video_gen.end_frame_asset_id")?;
        }
        if let Some(ratio) = aspect_ratio {
            validate_aspect_ratio(ratio)?;
        }
        if let Some(secs) = duration_secs
            && !(*secs >= MIN_VIDEO_GEN_DURATION_SECS && *secs <= MAX_VIDEO_GEN_DURATION_SECS)
        {
            return Err(ProtoError::InvalidField {
                field: "video_gen.duration_secs",
                reason: "duration_secs must be within 1..=60",
            });
        }
        if let Some(id) = deliverable_id {
            validate_identifier(id, "video_gen.deliverable_id")?;
        }
        if let Some(id) = track_id {
            validate_identifier(id, "video_gen.track_id")?;
        }
        if let Some(ticks) = timeline_start_ticks
            && *ticks < Ticks::ZERO
        {
            return Err(ProtoError::InvalidField {
                field: "video_gen.timeline_start_ticks",
                reason: "timeline_start_ticks cannot be negative",
            });
        }

        Ok(())
    }
}

/// Validates a `W:H` aspect ratio string with strictly positive bounded integer components.
pub fn validate_aspect_ratio(ratio: &str) -> Result<(), ProtoError> {
    if ratio.is_empty()
        || ratio.len() > MAX_VIDEO_GEN_ASPECT_RATIO_BYTES
        || ratio.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ProtoError::InvalidField {
            field: "video_gen.aspect_ratio",
            reason: "aspect_ratio must be a compact W:H ratio within 32 bytes",
        });
    }
    let Some((lhs, rhs)) = ratio.split_once(':') else {
        return Err(ProtoError::InvalidField {
            field: "video_gen.aspect_ratio",
            reason: "aspect_ratio must use W:H format (for example 16:9)",
        });
    };
    if rhs.contains(':')
        || lhs.is_empty()
        || rhs.is_empty()
        || !lhs.bytes().all(|b| b.is_ascii_digit())
        || !rhs.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ProtoError::InvalidField {
            field: "video_gen.aspect_ratio",
            reason: "aspect_ratio components must be positive ASCII integers in W:H format",
        });
    }
    let w: u32 = lhs.parse().map_err(|_| ProtoError::InvalidField {
        field: "video_gen.aspect_ratio",
        reason: "aspect_ratio width is out of range",
    })?;
    let h: u32 = rhs.parse().map_err(|_| ProtoError::InvalidField {
        field: "video_gen.aspect_ratio",
        reason: "aspect_ratio height is out of range",
    })?;
    if w == 0 || h == 0 || w > MAX_CANVAS_DIMENSION || h > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field: "video_gen.aspect_ratio",
            reason: "aspect_ratio dimensions must be within 1..=MAX_CANVAS_DIMENSION",
        });
    }
    Ok(())
}

/// Structured output metadata produced by a completed `video_gen` Media Job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoGenResult {
    pub job_id: String,
    pub asset_id: String,
    pub relative_path: String,
    pub duration_ticks: Ticks,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub has_audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_clip_id: Option<String>,
}

impl VideoGenResult {
    /// Validates all result identifiers, safe relative asset path, exact duration ticks,
    /// dimensions, and rational frame rate.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            job_id,
            asset_id,
            relative_path,
            duration_ticks,
            width,
            height,
            frame_rate,
            has_audio: _,
            clip_id,
            audio_clip_id,
        } = self;

        validate_identifier(job_id, "video_gen_result.job_id")?;
        validate_identifier(asset_id, "video_gen_result.asset_id")?;

        if relative_path.trim().is_empty()
            || relative_path.contains('\0')
            || relative_path.contains('\\')
            || relative_path.starts_with('/')
        {
            return Err(ProtoError::InvalidField {
                field: "video_gen_result.relative_path",
                reason: "relative_path must be a non-empty project-relative POSIX path",
            });
        }
        let path = Path::new(relative_path);
        if path.is_absolute() {
            return Err(ProtoError::InvalidField {
                field: "video_gen_result.relative_path",
                reason: "relative_path must not be an absolute path",
            });
        }
        validate_no_traversal(path)?;

        if *duration_ticks <= Ticks::ZERO {
            return Err(ProtoError::InvalidField {
                field: "video_gen_result.duration_ticks",
                reason: "duration_ticks must be strictly positive",
            });
        }
        if *width == 0
            || *height == 0
            || *width > MAX_CANVAS_DIMENSION
            || *height > MAX_CANVAS_DIMENSION
        {
            return Err(ProtoError::InvalidField {
                field: "video_gen_result.dimensions",
                reason: "width and height must be within 1..=MAX_CANVAS_DIMENSION",
            });
        }
        frame_rate.validate().map_err(|_| ProtoError::InvalidField {
            field: "video_gen_result.frame_rate",
            reason: "frame_rate must have positive numerator and denominator",
        })?;

        if let Some(id) = clip_id {
            validate_identifier(id, "video_gen_result.clip_id")?;
        }
        if let Some(id) = audio_clip_id {
            validate_identifier(id, "video_gen_result.audio_clip_id")?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_prompt_nul_and_aspect_ratio_upper_bound() {
        let req = VideoGenRequest {
            tool_id: None,
            prompt: "hello\0world".to_string(),
            reference_image_asset_id: None,
            end_frame_asset_id: None,
            aspect_ratio: None,
            duration_secs: None,
            seed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        };
        assert!(req.validate().is_err());

        assert!(validate_aspect_ratio(&format!("{}:9", MAX_CANVAS_DIMENSION + 1)).is_err());
        assert!(validate_aspect_ratio("16:9").is_ok());

        for bad_path in ["assets\\..\\escape.mp4", "assets\\clip.mp4"] {
            let res = VideoGenResult {
                job_id: "media-job-1".to_string(),
                asset_id: "vid-1".to_string(),
                relative_path: bad_path.to_string(),
                duration_ticks: Ticks::new(705_600_000),
                width: 640,
                height: 360,
                frame_rate: FrameRate::new(24, 1).expect("24fps"),
                has_audio: true,
                clip_id: None,
                audio_clip_id: None,
            };
            assert!(
                res.validate().is_err(),
                "backslash path `{bad_path}` must be rejected"
            );
        }
    }
}
