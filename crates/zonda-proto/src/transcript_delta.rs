use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use zonda_doc::{
    AudioClip, Clip, DocError, MAX_AUDIO_CLIPS_PER_TRACK, MAX_TRANSCRIPT_WORDS, TrackKind,
    TranscriptDocument, TranscriptWord, sha256_bytes,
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

/// Shift-aware hunk in a compact reversible [`TranscriptDocDelta::Patched`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptWordHunk {
    /// `count` consecutive words identical in `(text, duration, confidence_bps)` whose
    /// exact `zonda-time` tick intervals shift uniformly by `tick_shift`.
    Shared { count: u32, tick_shift: i64 },
    /// Literal words present in the pre-patch transcript replaced by words in the post-patch transcript.
    Replace {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        old_words: Vec<TranscriptWord>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        new_words: Vec<TranscriptWord>,
    },
}

/// Compact reversible transition for [`crate::DiffOp::TranscriptDocUpdated`].
///
/// When both pre- and post-update documents share the same header metadata (the common case for
/// Time Travel Snapshot restores across transcript cuts), stores shift-aware word hunks verified
/// by SHA-256 instead of duplicating two multi-megabyte full transcripts in undo history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptDocDelta {
    /// Full replacement when a transcript document is populated from `None`, unloaded to `None`,
    /// or its header metadata (`schema_version`, `id`, `source_media_id`, `language`) changed.
    Replaced {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_transcript_doc: Option<Box<TranscriptDocument>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_transcript_doc: Option<Box<TranscriptDocument>>,
    },
    /// Compact shift-aware word hunk delta between two versions of the same transcript document.
    Patched {
        old_sha256: String,
        new_sha256: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hunks: Vec<TranscriptWordHunk>,
    },
}

impl TranscriptDocDelta {
    /// Builds the most compact exact reversible delta from `old` to `new`.
    pub fn from_docs(
        old: Option<&TranscriptDocument>,
        new: Option<&TranscriptDocument>,
    ) -> Result<Self, ProtoError> {
        if let (Some(old_doc), Some(new_doc)) = (old, new)
            && old_doc.schema_version == new_doc.schema_version
            && old_doc.id == new_doc.id
            && old_doc.source_media_id == new_doc.source_media_id
            && old_doc.language == new_doc.language
        {
            old_doc.validate()?;
            new_doc.validate()?;
            let old_json = old_doc.to_json_pretty()?;
            let new_json = new_doc.to_json_pretty()?;
            let hunks = diff_transcript_words(&old_doc.words, &new_doc.words)?;
            return Ok(Self::Patched {
                old_sha256: sha256_bytes(old_json.as_bytes()),
                new_sha256: sha256_bytes(new_json.as_bytes()),
                hunks,
            });
        }
        Ok(Self::Replaced {
            old_transcript_doc: old.cloned().map(Box::new),
            new_transcript_doc: new.cloned().map(Box::new),
        })
    }

    /// Returns the exact inverse delta.
    pub fn invert(&self) -> Result<Self, ProtoError> {
        match self {
            Self::Replaced {
                old_transcript_doc,
                new_transcript_doc,
            } => Ok(Self::Replaced {
                old_transcript_doc: new_transcript_doc.clone(),
                new_transcript_doc: old_transcript_doc.clone(),
            }),
            Self::Patched {
                old_sha256,
                new_sha256,
                hunks,
            } => {
                let mut inv_hunks = Vec::with_capacity(hunks.len());
                for hunk in hunks {
                    match hunk {
                        TranscriptWordHunk::Shared { count, tick_shift } => {
                            let neg_shift =
                                tick_shift.checked_neg().ok_or(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "shared hunk tick_shift cannot be inverted",
                                })?;
                            inv_hunks.push(TranscriptWordHunk::Shared {
                                count: *count,
                                tick_shift: neg_shift,
                            });
                        }
                        TranscriptWordHunk::Replace {
                            old_words,
                            new_words,
                        } => {
                            inv_hunks.push(TranscriptWordHunk::Replace {
                                old_words: new_words.clone(),
                                new_words: old_words.clone(),
                            });
                        }
                    }
                }
                Ok(Self::Patched {
                    old_sha256: new_sha256.clone(),
                    new_sha256: old_sha256.clone(),
                    hunks: inv_hunks,
                })
            }
        }
    }

    /// Validates structural bounds and invariants of this delta for `transcript_id`.
    pub fn validate(&self, transcript_id: &str) -> Result<(), ProtoError> {
        match self {
            Self::Replaced {
                old_transcript_doc,
                new_transcript_doc,
            } => {
                if let Some(old) = old_transcript_doc {
                    old.validate()?;
                    if old.id != transcript_id {
                        return Err(ProtoError::InvalidField {
                            field: "diff.old_transcript_doc",
                            reason: "old_transcript_doc.id must match transcript_id",
                        });
                    }
                }
                if let Some(new) = new_transcript_doc {
                    new.validate()?;
                    if new.id != transcript_id {
                        return Err(ProtoError::InvalidField {
                            field: "diff.new_transcript_doc",
                            reason: "new_transcript_doc.id must match transcript_id",
                        });
                    }
                }
                Ok(())
            }
            Self::Patched {
                old_sha256,
                new_sha256,
                hunks,
            } => {
                if !is_lower_hex_sha256(old_sha256) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.old_sha256",
                        reason: "old_sha256 must be 64 lowercase hexadecimal characters",
                    });
                }
                if !is_lower_hex_sha256(new_sha256) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.new_sha256",
                        reason: "new_sha256 must be 64 lowercase hexadecimal characters",
                    });
                }
                if hunks.len() > MAX_TRANSCRIPT_WORDS {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.hunks",
                        reason: "transcript patch exceeds maximum allowed hunk count",
                    });
                }
                let mut total_old: usize = 0;
                let mut total_new: usize = 0;
                for hunk in hunks {
                    match hunk {
                        TranscriptWordHunk::Shared { count, tick_shift } => {
                            if *count == 0 {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "shared hunk count must be strictly positive",
                                });
                            }
                            if tick_shift.checked_neg().is_none() {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "shared hunk tick_shift out of invertible range",
                                });
                            }
                            total_old = total_old.saturating_add(*count as usize);
                            total_new = total_new.saturating_add(*count as usize);
                        }
                        TranscriptWordHunk::Replace {
                            old_words,
                            new_words,
                        } => {
                            if old_words.is_empty() && new_words.is_empty() {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "replace hunk must contain at least one old or new word",
                                });
                            }
                            for word in old_words {
                                word.validate(word.index)?;
                            }
                            for word in new_words {
                                word.validate(word.index)?;
                            }
                            total_old = total_old.saturating_add(old_words.len());
                            total_new = total_new.saturating_add(new_words.len());
                        }
                    }
                    if total_old > MAX_TRANSCRIPT_WORDS || total_new > MAX_TRANSCRIPT_WORDS {
                        return Err(ProtoError::InvalidField {
                            field: "diff.delta.hunks",
                            reason: "transcript patch word count exceeds MAX_TRANSCRIPT_WORDS",
                        });
                    }
                }
                Ok(())
            }
        }
    }

    /// Applies this delta against `current`, verifying exact pre-state match and post-state SHA-256.
    pub fn apply(
        &self,
        current: Option<&TranscriptDocument>,
    ) -> Result<Option<TranscriptDocument>, ProtoError> {
        match self {
            Self::Replaced {
                old_transcript_doc,
                new_transcript_doc,
            } => {
                if current != old_transcript_doc.as_deref() {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta",
                        reason: "transcript document state diverged from delta",
                    });
                }
                if let Some(doc) = new_transcript_doc {
                    doc.validate()?;
                    Ok(Some((**doc).clone()))
                } else {
                    Ok(None)
                }
            }
            Self::Patched {
                old_sha256,
                new_sha256,
                hunks,
            } => {
                let Some(current_doc) = current else {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta",
                        reason: "patched transcript delta requires an existing transcript document",
                    });
                };
                current_doc.validate()?;
                let current_json = current_doc.to_json_pretty()?;
                if sha256_bytes(current_json.as_bytes()) != *old_sha256 {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.old_sha256",
                        reason: "current transcript document checksum diverged from patch",
                    });
                }

                let mut old_cursor: usize = 0;
                let mut new_words: Vec<TranscriptWord> = Vec::with_capacity(current_doc.words.len());

                for hunk in hunks {
                    match hunk {
                        TranscriptWordHunk::Shared { count, tick_shift } => {
                            let end_cursor = old_cursor.checked_add(*count as usize).ok_or(
                                ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "shared hunk cursor overflow",
                                },
                            )?;
                            let Some(slice) = current_doc.words.get(old_cursor..end_cursor) else {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "shared hunk extends past current transcript words",
                                });
                            };
                            for word in slice {
                                let new_start = shift_ticks_exact(word.start, *tick_shift)?;
                                let new_end = shift_ticks_exact(word.end, *tick_shift)?;
                                let next_idx =
                                    u32::try_from(new_words.len()).map_err(|_| {
                                        ProtoError::InvalidField {
                                            field: "diff.delta.hunks",
                                            reason: "patched transcript word index overflow",
                                        }
                                    })?;
                                new_words.push(TranscriptWord {
                                    index: next_idx,
                                    text: word.text.clone(),
                                    start: new_start,
                                    end: new_end,
                                    confidence_bps: word.confidence_bps,
                                });
                            }
                            old_cursor = end_cursor;
                        }
                        TranscriptWordHunk::Replace {
                            old_words,
                            new_words: inserted,
                        } => {
                            let end_cursor = old_cursor.checked_add(old_words.len()).ok_or(
                                ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "replace hunk cursor overflow",
                                },
                            )?;
                            let Some(existing_slice) = current_doc.words.get(old_cursor..end_cursor)
                            else {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "replace hunk extends past current transcript words",
                                });
                            };
                            if existing_slice != old_words.as_slice() {
                                return Err(ProtoError::InvalidField {
                                    field: "diff.delta.hunks",
                                    reason: "replace hunk old_words diverged from current transcript",
                                });
                            }
                            old_cursor = end_cursor;
                            for word in inserted {
                                let expected_idx =
                                    u32::try_from(new_words.len()).map_err(|_| {
                                        ProtoError::InvalidField {
                                            field: "diff.delta.hunks",
                                            reason: "patched transcript word index overflow",
                                        }
                                    })?;
                                if word.index != expected_idx {
                                    return Err(ProtoError::InvalidField {
                                        field: "diff.delta.hunks",
                                        reason: "replace hunk new_words index is not densely ordered",
                                    });
                                }
                                new_words.push(word.clone());
                            }
                        }
                    }
                }

                if old_cursor != current_doc.words.len() {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.hunks",
                        reason: "transcript patch did not consume all words of current transcript",
                    });
                }

                let rebuilt = TranscriptDocument {
                    schema_version: current_doc.schema_version,
                    id: current_doc.id.clone(),
                    source_media_id: current_doc.source_media_id.clone(),
                    language: current_doc.language.clone(),
                    words: new_words,
                };
                rebuilt.validate()?;
                let rebuilt_json = rebuilt.to_json_pretty()?;
                if sha256_bytes(rebuilt_json.as_bytes()) != *new_sha256 {
                    return Err(ProtoError::InvalidField {
                        field: "diff.delta.new_sha256",
                        reason: "rebuilt transcript document checksum diverged from patch",
                    });
                }
                Ok(Some(rebuilt))
            }
        }
    }
}

fn is_lower_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn shift_ticks_exact(tick: Ticks, delta: i64) -> Result<Ticks, ProtoError> {
    let shifted = tick
        .as_i64()
        .checked_add(delta)
        .ok_or(ProtoError::InvalidField {
            field: "diff.delta.hunks",
            reason: "shifted tick overflow",
        })?;
    Ok(Ticks::new(shifted))
}

type WordSignature<'a> = (&'a str, i64, Option<u16>);

fn word_signature(word: &TranscriptWord) -> Result<WordSignature<'_>, ProtoError> {
    let dur = word
        .end
        .as_i64()
        .checked_sub(word.start.as_i64())
        .ok_or(ProtoError::InvalidField {
            field: "diff.delta",
            reason: "transcript word duration overflow",
        })?;
    Ok((word.text.as_str(), dur, word.confidence_bps))
}

fn words_shift_delta(old_word: &TranscriptWord, new_word: &TranscriptWord) -> Option<i64> {
    let old_dur = old_word.end.as_i64().checked_sub(old_word.start.as_i64())?;
    let new_dur = new_word.end.as_i64().checked_sub(new_word.start.as_i64())?;
    if old_word.text != new_word.text
        || old_dur != new_dur
        || old_word.confidence_bps != new_word.confidence_bps
    {
        return None;
    }
    let shift = new_word.start.as_i64().checked_sub(old_word.start.as_i64())?;
    // Ensure `shift.checked_neg()` is defined so the hunk is always invertible.
    let _ = shift.checked_neg()?;
    Some(shift)
}

fn run_match_len(
    old: &[TranscriptWord],
    old_start: usize,
    new: &[TranscriptWord],
    new_start: usize,
    shift: i64,
    cap: usize,
) -> usize {
    let mut matched = 0usize;
    while matched < cap {
        let Some(ow) = old.get(old_start.saturating_add(matched)) else {
            break;
        };
        let Some(nw) = new.get(new_start.saturating_add(matched)) else {
            break;
        };
        if words_shift_delta(ow, nw) == Some(shift) {
            matched = matched.saturating_add(1);
        } else {
            break;
        }
    }
    matched
}

fn diff_transcript_words(
    old: &[TranscriptWord],
    new: &[TranscriptWord],
) -> Result<Vec<TranscriptWordHunk>, ProtoError> {
    const MAX_ANCHOR_PROBES: usize = 8;
    const LOCAL_SCAN_LIMIT: usize = 64;

    let mut new_positions: HashMap<WordSignature<'_>, Vec<usize>> =
        HashMap::with_capacity(new.len());
    for (idx, word) in new.iter().enumerate() {
        new_positions
            .entry(word_signature(word)?)
            .or_default()
            .push(idx);
    }

    let mut old_positions: HashMap<WordSignature<'_>, Vec<usize>> =
        HashMap::with_capacity(old.len());
    for (idx, word) in old.iter().enumerate() {
        old_positions
            .entry(word_signature(word)?)
            .or_default()
            .push(idx);
    }

    let mut hunks: Vec<TranscriptWordHunk> = Vec::new();
    let mut old_i: usize = 0;
    let mut new_i: usize = 0;

    while old_i < old.len() && new_i < new.len() {
        let (Some(ow), Some(nw)) = (old.get(old_i), new.get(new_i)) else {
            break;
        };
        if let Some(shift) = words_shift_delta(ow, nw) {
            let max_run = old.len().saturating_sub(old_i).min(new.len().saturating_sub(new_i));
            let matched = run_match_len(old, old_i, new, new_i, shift, max_run);
            if matched > 0 {
                let count = u32::try_from(matched).map_err(|_| ProtoError::InvalidField {
                    field: "diff.delta.hunks",
                    reason: "shared hunk count overflow",
                })?;
                hunks.push(TranscriptWordHunk::Shared {
                    count,
                    tick_shift: shift,
                });
                old_i = old_i.saturating_add(matched);
                new_i = new_i.saturating_add(matched);
                continue;
            }
        }

        // Find the nearest resync point `(cand_old, cand_new)` with `cand_old >= old_i` and
        // `cand_new >= new_i`, preferring multi-word runs and smallest skipped distance.
        let mut best: Option<(usize, usize, usize, usize)> = None; // (run_quality, cost, cand_old, cand_new)

        let consider = |best: &mut Option<(usize, usize, usize, usize)>,
                        cand_old: usize,
                        cand_new: usize| {
            let (Some(co), Some(cn)) = (old.get(cand_old), new.get(cand_new)) else {
                return;
            };
            let Some(shift) = words_shift_delta(co, cn) else {
                return;
            };
            let run = run_match_len(old, cand_old, new, cand_new, shift, 4);
            if run == 0 {
                return;
            }
            let cost = cand_old
                .saturating_sub(old_i)
                .saturating_add(cand_new.saturating_sub(new_i));
            let better = match *best {
                None => true,
                Some((best_run, best_cost, _, _)) => {
                    (run >= 2 && best_run < 2)
                        || ((run >= 2) == (best_run >= 2)
                            && (cost < best_cost || (cost == best_cost && run > best_run)))
                }
            };
            if better {
                *best = Some((run, cost, cand_old, cand_new));
            }
        };

        // 1. Look up `old[old_i..old_i+LOCAL_SCAN_LIMIT]` inside `new[new_i..]`.
        let old_scan_end = old_i.saturating_add(LOCAL_SCAN_LIMIT).min(old.len());
        for cand_old in old_i..old_scan_end {
            if let Some(word) = old.get(cand_old)
                && let Ok(sig) = word_signature(word)
                && let Some(positions) = new_positions.get(&sig)
            {
                let start_pos = positions.partition_point(|&idx| idx < new_i);
                for &cand_new in positions
                    .get(start_pos..)
                    .unwrap_or(&[])
                    .iter()
                    .take(MAX_ANCHOR_PROBES)
                {
                    consider(&mut best, cand_old, cand_new);
                }
            }
        }

        // 2. Look up `new[new_i..new_i+LOCAL_SCAN_LIMIT]` inside `old[old_i..]`.
        let new_scan_end = new_i.saturating_add(LOCAL_SCAN_LIMIT).min(new.len());
        for cand_new in new_i..new_scan_end {
            if let Some(word) = new.get(cand_new)
                && let Ok(sig) = word_signature(word)
                && let Some(positions) = old_positions.get(&sig)
            {
                let start_pos = positions.partition_point(|&idx| idx < old_i);
                for &cand_old in positions
                    .get(start_pos..)
                    .unwrap_or(&[])
                    .iter()
                    .take(MAX_ANCHOR_PROBES)
                {
                    consider(&mut best, cand_old, cand_new);
                }
            }
        }

        if let Some((_, _, next_old, next_new)) = best {
            let old_slice = old.get(old_i..next_old).unwrap_or(&[]);
            let new_slice = new.get(new_i..next_new).unwrap_or(&[]);
            if !old_slice.is_empty() || !new_slice.is_empty() {
                hunks.push(TranscriptWordHunk::Replace {
                    old_words: old_slice.to_vec(),
                    new_words: new_slice.to_vec(),
                });
            }
            old_i = next_old;
            new_i = next_new;
        } else {
            break;
        }
    }

    if old_i < old.len() || new_i < new.len() {
        hunks.push(TranscriptWordHunk::Replace {
            old_words: old.get(old_i..).unwrap_or(&[]).to_vec(),
            new_words: new.get(new_i..).unwrap_or(&[]).to_vec(),
        });
    }

    Ok(hunks)
}
