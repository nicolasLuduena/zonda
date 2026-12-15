use zonda_doc::{
    AudioClip, Clip, DocError, MAX_AUDIO_CLIPS_PER_TRACK, TrackKind, TranscriptDocument,
    TranscriptWord,
};
use zonda_time::{Ticks, TimeRange};

use crate::diff::{AudioTrackClipsDelta, TrackClipsDelta};
use crate::error::ProtoError;

/// Maps a pre-cut tick `tick` across sorted, disjoint `removed_ranges` into post-cut coordinates
/// using exact `zonda-time` integer ticks (zero floating-point arithmetic).
pub fn collapse_tick_across_removed_ranges(
    tick: Ticks,
    removed_ranges: &[TimeRange],
) -> Result<Ticks, ProtoError> {
    let mut removed_before = Ticks::ZERO;
    for range in removed_ranges {
        if tick <= range.start {
            break;
        }
        let overlap_end = tick.min(range.end);
        let delta = overlap_end
            .checked_sub(range.start)
            .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
        removed_before = removed_before
            .checked_add(delta)
            .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    }
    tick.checked_sub(removed_before)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))
}

/// Inverse of [`collapse_tick_across_removed_ranges`] for any start tick of a positive-duration
/// segment that was strictly disjoint from every range in `removed_ranges`.
pub fn expand_tick_across_removed_ranges(
    collapsed_start: Ticks,
    removed_ranges: &[TimeRange],
) -> Result<Ticks, ProtoError> {
    let mut shift = Ticks::ZERO;
    for range in removed_ranges {
        let collapsed_cut = range
            .start
            .checked_sub(shift)
            .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
        if collapsed_start < collapsed_cut {
            break;
        }
        let dur = range
            .duration()
            .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
        shift = shift
            .checked_add(dur)
            .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    }
    collapsed_start
        .checked_add(shift)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))
}

/// Rebuilds a [`TranscriptDocument`] by applying a forward (`reverted = false`) or inverse
/// (`reverted = true`) transcript cut delta using only `transcript_removed_ranges` and
/// `removed_words`.
pub fn apply_transcript_words_delta(
    current: &TranscriptDocument,
    transcript_removed_ranges: &[TimeRange],
    removed_words: &[TranscriptWord],
    reverted: bool,
) -> Result<TranscriptDocument, ProtoError> {
    current.validate()?;
    if !reverted {
        let mut expected_removed_iter = removed_words.iter();
        let mut new_words = Vec::with_capacity(current.words.len());

        for word in &current.words {
            let word_range = TimeRange::new(word.start, word.end)
                .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
            let mut covered = false;
            for removed in transcript_removed_ranges {
                if removed.start <= word_range.start && word_range.end <= removed.end {
                    covered = true;
                    break;
                }
                if removed.intersects(word_range) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.transcript_removed_ranges",
                        reason: "transcript cut boundary cannot split inside a single word",
                    });
                }
            }
            if covered {
                let Some(expected) = expected_removed_iter.next() else {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "transcript cut delta is missing a removed word",
                    });
                };
                if expected != word {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "removed word in transcript cut delta diverged from current transcript",
                    });
                }
                continue;
            }

            let new_start =
                collapse_tick_across_removed_ranges(word.start, transcript_removed_ranges)?;
            let new_end =
                collapse_tick_across_removed_ranges(word.end, transcript_removed_ranges)?;
            let next_idx = u32::try_from(new_words.len()).map_err(|_| ProtoError::InvalidField {
                field: "diff.transcript",
                reason: "updated transcript word index overflow",
            })?;
            new_words.push(TranscriptWord {
                index: next_idx,
                text: word.text.clone(),
                start: new_start,
                end: new_end,
                confidence_bps: word.confidence_bps,
            });
        }

        if expected_removed_iter.next().is_some() {
            return Err(ProtoError::InvalidField {
                field: "diff.removed_words",
                reason: "transcript cut delta contains extra removed words not present in current transcript",
            });
        }

        let updated = TranscriptDocument {
            schema_version: current.schema_version,
            id: current.id.clone(),
            source_media_id: current.source_media_id.clone(),
            language: current.language.clone(),
            words: new_words,
        };
        updated.validate()?;
        Ok(updated)
    } else {
        let mut combined =
            Vec::with_capacity(current.words.len().saturating_add(removed_words.len()));

        for word in &current.words {
            let word_dur = word
                .end
                .checked_sub(word.start)
                .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
            let restored_start =
                expand_tick_across_removed_ranges(word.start, transcript_removed_ranges)?;
            let restored_end = restored_start
                .checked_add(word_dur)
                .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
            combined.push((
                restored_start,
                restored_end,
                word.text.clone(),
                word.confidence_bps,
                None::<u32>,
            ));
        }

        for word in removed_words {
            combined.push((
                word.start,
                word.end,
                word.text.clone(),
                word.confidence_bps,
                Some(word.index),
            ));
        }

        combined.sort_by_key(|(start, end, _, _, _)| (*start, *end));
        let mut restored_words = Vec::with_capacity(combined.len());
        for (idx, (start, end, text, confidence_bps, expected_orig_idx)) in
            combined.into_iter().enumerate()
        {
            let dense_idx = u32::try_from(idx).map_err(|_| ProtoError::InvalidField {
                field: "diff.transcript",
                reason: "restored transcript word index overflow",
            })?;
            if let Some(expected) = expected_orig_idx
                && expected != dense_idx
            {
                return Err(ProtoError::InvalidField {
                    field: "diff.removed_words",
                    reason: "restored removed word index diverged from pre-cut position",
                });
            }
            restored_words.push(TranscriptWord {
                index: dense_idx,
                text,
                start,
                end,
                confidence_bps,
            });
        }

        let restored = TranscriptDocument {
            schema_version: current.schema_version,
            id: current.id.clone(),
            source_media_id: current.source_media_id.clone(),
            language: current.language.clone(),
            words: restored_words,
        };
        restored.validate()?;
        Ok(restored)
    }
}

/// Applies a compact [`TrackClipsDelta`] forward (`reverted = false`) or inversely
/// (`reverted = true`) onto a [`zonda_doc::Track`]'s clip vector.
pub fn apply_track_clips_delta(
    current_clips: &[Clip],
    track_kind: TrackKind,
    transcript_id: &str,
    removed_ranges: &[TimeRange],
    transcript_removed_ranges: &[TimeRange],
    delta: &TrackClipsDelta,
    reverted: bool,
) -> Result<Vec<Clip>, ProtoError> {
    let (to_remove, to_insert) = if reverted {
        (&delta.inserted_clips, &delta.removed_clips)
    } else {
        (&delta.removed_clips, &delta.inserted_clips)
    };

    let mut working = current_clips.to_vec();

    // Remove expected clips in strictly descending index order, verifying exact content match.
    for entry in to_remove.iter().rev() {
        let Some(existing) = working.get(entry.index) else {
            return Err(ProtoError::InvalidField {
                field: "diff.track_deltas",
                reason: "track delta clip index out of bounds",
            });
        };
        if existing != &entry.clip {
            return Err(ProtoError::InvalidField {
                field: "diff.track_deltas",
                reason: "track clip diverged from transcript cut delta",
            });
        }
        let _ = working.remove(entry.index);
    }

    // Shift surviving clips in exact zonda-time ticks.
    for clip in &mut working {
        clip.timeline_in = if reverted {
            expand_tick_across_removed_ranges(clip.timeline_in, removed_ranges)?
        } else {
            collapse_tick_across_removed_ranges(clip.timeline_in, removed_ranges)?
        };
        if track_kind == TrackKind::Caption && clip.media_id == transcript_id {
            clip.source_in = if reverted {
                expand_tick_across_removed_ranges(clip.source_in, transcript_removed_ranges)?
            } else {
                collapse_tick_across_removed_ranges(clip.source_in, transcript_removed_ranges)?
            };
        }
    }

    // Re-insert replacement clips in strictly ascending index order.
    for entry in to_insert {
        if entry.index > working.len() {
            return Err(ProtoError::InvalidField {
                field: "diff.track_deltas",
                reason: "track delta insert index out of bounds",
            });
        }
        working.insert(entry.index, entry.clip.clone());
    }

    Ok(working)
}

/// Applies a compact [`AudioTrackClipsDelta`] forward (`reverted = false`) or inversely
/// (`reverted = true`) onto a [`zonda_doc::AudioTrack`]'s clip vector.
pub fn apply_audio_track_clips_delta(
    current_clips: &[AudioClip],
    removed_ranges: &[TimeRange],
    delta: &AudioTrackClipsDelta,
    reverted: bool,
) -> Result<Vec<AudioClip>, ProtoError> {
    let (to_remove, to_insert) = if reverted {
        (&delta.inserted_clips, &delta.removed_clips)
    } else {
        (&delta.removed_clips, &delta.inserted_clips)
    };

    let mut working = current_clips.to_vec();

    for entry in to_remove.iter().rev() {
        let Some(existing) = working.get(entry.index) else {
            return Err(ProtoError::InvalidField {
                field: "diff.audio_track_deltas",
                reason: "audio track delta clip index out of bounds",
            });
        };
        if existing != &entry.clip {
            return Err(ProtoError::InvalidField {
                field: "diff.audio_track_deltas",
                reason: "audio clip diverged from transcript cut delta",
            });
        }
        let _ = working.remove(entry.index);
    }

    for clip in &mut working {
        clip.timeline_in = if reverted {
            expand_tick_across_removed_ranges(clip.timeline_in, removed_ranges)?
        } else {
            collapse_tick_across_removed_ranges(clip.timeline_in, removed_ranges)?
        };
    }

    for entry in to_insert {
        if entry.index > working.len() {
            return Err(ProtoError::InvalidField {
                field: "diff.audio_track_deltas",
                reason: "audio track delta insert index out of bounds",
            });
        }
        working.insert(entry.index, entry.clip.clone());
    }

    if working.len() > MAX_AUDIO_CLIPS_PER_TRACK {
        return Err(ProtoError::InvalidField {
            field: "diff.audio_track_deltas",
            reason: "audio track delta exceeds maximum allowed clip count",
        });
    }

    Ok(working)
}
