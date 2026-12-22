use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_time::{Rational, Ticks, TimeRange};

use crate::document::{MediaKind, SmartMedia, validate_identifier, validate_label};
use crate::error::DocError;
use crate::source_bounds::{ClipSource, ClipSourceKind};

/// Maximum linear amplitude gain accepted on an [`AudioTrack`] or [`AudioClip`] (`4.0` ≈ `+12 dB`).
pub const MAX_AUDIO_GAIN: f32 = 4.0;

/// Maximum number of [`AudioTrack`] lanes accepted for a single timed `Composition`.
pub const MAX_AUDIO_TRACKS: usize = 64;

/// Maximum number of [`AudioClip`]s accepted inside a single [`AudioTrack`].
pub const MAX_AUDIO_CLIPS_PER_TRACK: usize = 4_096;

/// Bounded temporal audio segment placed on an [`AudioTrack`] mapping a source [`SmartMedia`]
/// interval onto exact `zonda-time` Timeline ticks with rational playback rate, linear gain, and mute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioClip {
    pub id: String,
    pub name: String,
    pub media_id: String,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    /// Linear amplitude gain multiplier (`0.0..=MAX_AUDIO_GAIN`; `1.0` = unity `0 dB`).
    pub gain: f32,
    /// When `true`, this clip is muted during evaluation and mixing.
    #[serde(default)]
    pub muted: bool,
}

impl AudioClip {
    /// Returns the half-open Timeline interval `[timeline_in, timeline_in + duration)`.
    pub fn timeline_range(&self) -> Result<TimeRange, DocError> {
        Ok(TimeRange::from_start_duration(
            self.timeline_in,
            self.duration,
        )?)
    }

    pub fn validate(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        timeline_duration: Ticks,
    ) -> Result<TimeRange, DocError> {
        let Self {
            id,
            name,
            media_id,
            timeline_in,
            duration,
            source_in,
            playback_rate,
            gain,
            muted,
        } = self;

        let _ = muted;
        validate_identifier(id, "audio_clip.id")?;
        validate_label(name, "audio_clip.name")?;
        validate_identifier(media_id, "audio_clip.media_id")?;

        if *timeline_in < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "audio_clip.timeline_in",
                reason: "audio clip timeline_in cannot be negative",
            });
        }
        if *duration <= Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "audio_clip.duration",
                reason: "audio clip duration must be strictly positive",
            });
        }
        if *source_in < Ticks::ZERO {
            return Err(DocError::InvalidField {
                field: "audio_clip.source_in",
                reason: "audio clip source_in cannot be negative",
            });
        }
        if !playback_rate.is_positive() {
            return Err(DocError::InvalidField {
                field: "audio_clip.playback_rate",
                reason: "audio clip playback_rate must be strictly positive",
            });
        }
        validate_audio_gain(*gain, "audio_clip.gain")?;

        let range = self.timeline_range()?;
        if range.end > timeline_duration {
            return Err(DocError::InvalidField {
                field: "audio_clip.duration",
                reason: "audio clip interval exceeds timeline duration",
            });
        }

        let Some(asset) = media.get(media_id) else {
            return Err(DocError::MissingReference {
                kind: "smart_media",
                id: media_id.clone(),
            });
        };
        match asset.kind {
            MediaKind::Audio | MediaKind::Video => {}
            MediaKind::Image | MediaKind::Font => {
                return Err(DocError::InvalidField {
                    field: "audio_clip.media_id",
                    reason: "audio clip must reference audio or video SmartMedia",
                });
            }
        }

        // Verify source_out computation cannot overflow i64 ticks.
        let scaled_dur = duration.checked_mul_rational(*playback_rate)?;
        let _ = source_in.checked_add(scaled_dur)?;
        if let Some(source_duration) = asset.duration {
            ClipSource {
                clip_id: id,
                kind: ClipSourceKind::Media,
                source_id: media_id,
                source_duration,
            }
            .check(*source_in, *duration, *playback_rate)?;
        }

        Ok(range)
    }
}

/// Horizontal audio lane within a timed `Composition` holding non-overlapping [`AudioClip`]s
/// with track-level gain and mute routing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTrack {
    pub id: String,
    pub name: String,
    /// Linear amplitude gain multiplier (`0.0..=MAX_AUDIO_GAIN`; `1.0` = unity `0 dB`).
    pub gain: f32,
    /// When `true`, every clip on this track is muted during evaluation and mixing.
    #[serde(default)]
    pub muted: bool,
    pub clips: Vec<AudioClip>,
}

impl AudioTrack {
    pub fn validate(
        &self,
        media: &BTreeMap<String, SmartMedia>,
        timeline_duration: Ticks,
    ) -> Result<(), DocError> {
        let Self {
            id,
            name,
            gain,
            muted,
            clips,
        } = self;

        let _ = muted;
        validate_identifier(id, "audio_track.id")?;
        validate_label(name, "audio_track.name")?;
        validate_audio_gain(*gain, "audio_track.gain")?;

        if clips.len() > MAX_AUDIO_CLIPS_PER_TRACK {
            return Err(DocError::InvalidField {
                field: "audio_track.clips",
                reason: "audio track exceeds maximum allowed clip count",
            });
        }

        let mut seen_clip_ids = BTreeSet::new();
        let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
        for clip in clips {
            let range = clip.validate(media, timeline_duration)?;
            if !seen_clip_ids.insert(clip.id.as_str()) {
                return Err(DocError::InvalidField {
                    field: "audio_track.clips",
                    reason: "duplicate clip id within audio track",
                });
            }
            for prev in &ranges {
                if prev.intersects(range) {
                    return Err(DocError::InvalidField {
                        field: "audio_track.clips",
                        reason: "clips on the same audio track must not overlap",
                    });
                }
            }
            ranges.push(range);
        }

        Ok(())
    }
}

pub(crate) fn validate_audio_gain(gain: f32, field: &'static str) -> Result<(), DocError> {
    if !gain.is_finite() || !(0.0..=MAX_AUDIO_GAIN).contains(&gain) {
        return Err(DocError::InvalidField {
            field,
            reason: "audio gain must be finite and within [0.0, MAX_AUDIO_GAIN]",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::MediaStorage;

    fn sample_audio_media() -> BTreeMap<String, SmartMedia> {
        let mut media = BTreeMap::new();
        media.insert(
            "a1".to_string(),
            SmartMedia {
                id: "a1".to_string(),
                kind: MediaKind::Audio,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/a1.wav".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 2_048,
                width: 0,
                height: 0,
                duration: None,
            },
        );
        media
    }

    #[test]
    fn adjacent_half_open_audio_clips_are_valid_while_overlapping_ones_fail() {
        let media = sample_audio_media();
        let one_sec = Ticks::from_seconds(1).expect("1s");
        let half_sec = Ticks::from_millis(500).expect("500ms");

        let adjacent = AudioTrack {
            id: "ta1".to_string(),
            name: "Adjacent".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![
                AudioClip {
                    id: "c1".to_string(),
                    name: "First".to_string(),
                    media_id: "a1".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: half_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                },
                AudioClip {
                    id: "c2".to_string(),
                    name: "Second".to_string(),
                    media_id: "a1".to_string(),
                    timeline_in: half_sec,
                    duration: half_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                },
            ],
        };
        assert!(adjacent.validate(&media, one_sec).is_ok());

        let mut overlapping = adjacent;
        overlapping.clips[1].timeline_in = Ticks::new(half_sec.as_i64() - 1);
        assert!(overlapping.validate(&media, one_sec).is_err());
    }
}
