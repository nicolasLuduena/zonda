use zonda_time::{Rational, Ticks, TimeError};

use crate::error::DocError;

/// What a clip reads from: the part of [`DocError::ClipPastSourceEnd`] that names its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipSourceKind {
    Media,
    Transcript,
}

impl std::fmt::Display for ClipSourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Media => "media",
            Self::Transcript => "transcript",
        })
    }
}

/// Whether `duration` Timeline ticks played at `playback_rate` from `source_in` end inside a source
/// of `source_duration` ticks.
///
/// Compares `source_in * den + duration * num <= source_duration * den` in `i128`, so a clip that
/// reads a fraction of a tick too much does not fit either.
pub fn source_interval_fits(
    source_in: Ticks,
    duration: Ticks,
    playback_rate: Rational,
    source_duration: Ticks,
) -> Result<bool, TimeError> {
    let den = i128::from(playback_rate.den());
    let source_out = i128::from(source_in.as_i64())
        .checked_mul(den)
        .and_then(|start| {
            i128::from(duration.as_i64())
                .checked_mul(i128::from(playback_rate.num()))
                .and_then(|span| start.checked_add(span))
        })
        .ok_or(TimeError::Overflow)?;
    let source_end = i128::from(source_duration.as_i64())
        .checked_mul(den)
        .ok_or(TimeError::Overflow)?;
    Ok(source_out <= source_end)
}

/// The bounds check of every clip kind, with the ids its error names.
pub(crate) struct ClipSource<'a> {
    pub(crate) clip_id: &'a str,
    pub(crate) kind: ClipSourceKind,
    pub(crate) source_id: &'a str,
    pub(crate) source_duration: Ticks,
}

impl ClipSource<'_> {
    pub(crate) fn check(
        &self,
        source_in: Ticks,
        duration: Ticks,
        playback_rate: Rational,
    ) -> Result<(), DocError> {
        if source_interval_fits(source_in, duration, playback_rate, self.source_duration)? {
            return Ok(());
        }
        Err(DocError::ClipPastSourceEnd {
            clip_id: self.clip_id.to_string(),
            source_kind: self.kind,
            source_id: self.source_id.to_string(),
            source_duration: self.source_duration,
        })
    }
}
