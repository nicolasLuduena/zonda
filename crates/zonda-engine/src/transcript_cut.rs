use std::collections::{BTreeMap, BTreeSet};

use zonda_doc::{
    AudioClip, Clip, CompositionKind, DocError, MAX_TRANSCRIPT_BYTES, Project, TrackKind,
    TranscriptAsset, TranscriptDocument, TranscriptWord, sha256_bytes,
};
use zonda_proto::{
    AudioTrackClipsDelta, DiffOp, IndexedAudioClip, IndexedClip, MAX_TRANSCRIPT_CUT_SPANS,
    TimedShapeTransition, TrackClipsDelta, TranscriptCutMode, TranscriptCutSpan,
    apply_audio_track_clips_delta, apply_timed_shape_transitions, apply_track_clips_delta,
    apply_transcript_words_delta, collapse_tick_across_removed_ranges,
    expand_tick_across_removed_ranges,
};
use zonda_time::{Ticks, TimeRange};

use crate::error::EngineError;
use crate::timeline::{
    SourceBoundsCheck, compute_ripple_deleted_audio_clips_for_range,
    compute_ripple_deleted_clips_for_range, compute_ripple_timed_shape_transitions,
    find_timeline_mut, validate_clip_source_bounds,
};

/// Compiled exact `zonda-time` removal plan derived from a [`TranscriptDocument`] and
/// [`TranscriptCutSpan`] selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledTranscriptCutPlan {
    /// Sorted, disjoint positive [`TimeRange`]s to remove in Timeline coordinates.
    pub timeline_removed_ranges: Vec<TimeRange>,
    /// Sorted, disjoint positive [`TimeRange`]s to remove in Transcript-local coordinates.
    pub transcript_removed_ranges: Vec<TimeRange>,
    /// Exact total removed duration in `zonda-time` ticks.
    pub total_removed_ticks: Ticks,
}

/// Purely compiles transcript word and/or silence spans into sorted, disjoint exact `zonda-time`
/// removal ranges (zero floating-point arithmetic).
pub fn compile_transcript_cut_plan(
    transcript: &TranscriptDocument,
    mode: TranscriptCutMode,
    spans: &[TranscriptCutSpan],
    timeline_offset: Ticks,
    timeline_duration: Ticks,
) -> Result<CompiledTranscriptCutPlan, EngineError> {
    transcript.validate()?;
    if timeline_offset < Ticks::ZERO {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "timeline_offset cannot be negative",
        });
    }
    if timeline_duration <= Ticks::ZERO {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "timeline duration must be strictly positive",
        });
    }
    if spans.is_empty() {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript cut must specify at least one word or silence span",
        });
    }
    if spans.len() > MAX_TRANSCRIPT_CUT_SPANS {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript cut exceeds maximum allowed span count",
        });
    }

    let transcript_duration = transcript.duration();
    let transcript_timeline_end = timeline_offset
        .checked_add(transcript_duration)
        .map_err(DocError::Time)?;
    if transcript_timeline_end > timeline_duration {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript spans exceed composition timeline duration",
        });
    }

    let word_count = u32::try_from(transcript.words.len()).map_err(|_| {
        EngineError::InvalidTranscriptCut {
            reason: "transcript word count overflow",
        }
    })?;

    let (transcript_removed_ranges, timeline_removed_ranges) = match mode {
        TranscriptCutMode::DeleteSpans => {
            let mut raw_tr_ranges: Vec<TimeRange> = Vec::new();
            let mut min_silences_over: Option<Ticks> = None;

            for span in spans {
                match *span {
                    TranscriptCutSpan::Words {
                        start_index,
                        end_index,
                    } => {
                        if start_index > end_index {
                            return Err(EngineError::InvalidTranscriptCut {
                                reason: "word span start_index must be <= end_index",
                            });
                        }
                        if end_index >= word_count {
                            return Err(EngineError::WordIndexOutOfRange {
                                index: end_index,
                                word_count,
                            });
                        }
                        let start_word =
                            transcript
                                .words
                                .get(start_index as usize)
                                .ok_or(EngineError::WordIndexOutOfRange {
                                    index: start_index,
                                    word_count,
                                })?;
                        let end_word =
                            transcript
                                .words
                                .get(end_index as usize)
                                .ok_or(EngineError::WordIndexOutOfRange {
                                    index: end_index,
                                    word_count,
                                })?;
                        let range = TimeRange::new(start_word.start, end_word.end)
                            .map_err(DocError::Time)?;
                        raw_tr_ranges.push(range);
                    }
                    TranscriptCutSpan::Silence { after_word_index } => match after_word_index {
                        None => {
                            let first_word = transcript.words.first().ok_or(
                                EngineError::InvalidTranscriptCut {
                                    reason: "transcript has no words",
                                },
                            )?;
                            if first_word.start <= Ticks::ZERO {
                                return Err(EngineError::InvalidTranscriptCut {
                                    reason: "no leading silence exists before word 0",
                                });
                            }
                            let range = TimeRange::new(Ticks::ZERO, first_word.start)
                                .map_err(DocError::Time)?;
                            raw_tr_ranges.push(range);
                        }
                        Some(idx) => {
                            if idx >= word_count {
                                return Err(EngineError::WordIndexOutOfRange {
                                    index: idx,
                                    word_count,
                                });
                            }
                            let next_idx = idx.checked_add(1).ok_or(
                                EngineError::WordIndexOutOfRange {
                                    index: idx,
                                    word_count,
                                },
                            )?;
                            if next_idx >= word_count {
                                return Err(EngineError::InvalidTranscriptCut {
                                    reason: "inter-word silence requires a following word",
                                });
                            }
                            let left = transcript.words.get(idx as usize).ok_or(
                                EngineError::WordIndexOutOfRange {
                                    index: idx,
                                    word_count,
                                },
                            )?;
                            let right = transcript.words.get(next_idx as usize).ok_or(
                                EngineError::WordIndexOutOfRange {
                                    index: next_idx,
                                    word_count,
                                },
                            )?;
                            if right.start <= left.end {
                                return Err(EngineError::InvalidTranscriptCut {
                                    reason: "no silence gap exists after specified word index",
                                });
                            }
                            let range =
                                TimeRange::new(left.end, right.start).map_err(DocError::Time)?;
                            raw_tr_ranges.push(range);
                        }
                    },
                    TranscriptCutSpan::SilencesOver { min_duration } => {
                        if min_duration <= Ticks::ZERO {
                            return Err(EngineError::InvalidTranscriptCut {
                                reason: "silences_over min_duration must be strictly positive",
                            });
                        }
                        min_silences_over = Some(match min_silences_over {
                            Some(existing) => existing.min(min_duration),
                            None => min_duration,
                        });
                    }
                }
            }

            // Scan transcript silence gaps at most once using the smallest requested threshold
            // (the union of `{gap >= t_i}` equals `{gap >= min(t_i)}`), preventing O(spans * words)
            // memory amplification when many `SilencesOver` selectors are supplied.
            if let Some(min_duration) = min_silences_over {
                if let Some(first_word) = transcript.words.first()
                    && first_word.start >= min_duration
                {
                    let range =
                        TimeRange::new(Ticks::ZERO, first_word.start).map_err(DocError::Time)?;
                    raw_tr_ranges.push(range);
                }
                for pair in transcript.words.windows(2) {
                    if let (Some(prev), Some(next)) = (pair.first(), pair.get(1)) {
                        let gap = next.start.checked_sub(prev.end).map_err(DocError::Time)?;
                        if gap >= min_duration {
                            let range =
                                TimeRange::new(prev.end, next.start).map_err(DocError::Time)?;
                            raw_tr_ranges.push(range);
                        }
                    }
                }
            }

            if raw_tr_ranges.is_empty() {
                let reason = if min_silences_over.is_some() {
                    "no silence gaps met the requested minimum duration"
                } else {
                    "transcript cut resolved to zero removable timeline ranges"
                };
                return Err(EngineError::InvalidTranscriptCut { reason });
            }

            let tr_removed = coalesce_time_ranges(raw_tr_ranges)?;
            let mut tl_removed = Vec::with_capacity(tr_removed.len());
            for range in &tr_removed {
                let tl_start = timeline_offset
                    .checked_add(range.start)
                    .map_err(DocError::Time)?;
                let tl_end = timeline_offset
                    .checked_add(range.end)
                    .map_err(DocError::Time)?;
                if tl_end > timeline_duration {
                    return Err(EngineError::InvalidTranscriptCut {
                        reason: "transcript cut range exceeds timeline duration",
                    });
                }
                tl_removed.push(TimeRange::new(tl_start, tl_end).map_err(DocError::Time)?);
            }
            (tr_removed, tl_removed)
        }
        TranscriptCutMode::KeepSpans => {
            let mut raw_kept: Vec<TimeRange> = Vec::with_capacity(spans.len());
            for span in spans {
                match *span {
                    TranscriptCutSpan::Words {
                        start_index,
                        end_index,
                    } => {
                        if start_index > end_index {
                            return Err(EngineError::InvalidTranscriptCut {
                                reason: "word span start_index must be <= end_index",
                            });
                        }
                        if end_index >= word_count {
                            return Err(EngineError::WordIndexOutOfRange {
                                index: end_index,
                                word_count,
                            });
                        }
                        let start_word =
                            transcript
                                .words
                                .get(start_index as usize)
                                .ok_or(EngineError::WordIndexOutOfRange {
                                    index: start_index,
                                    word_count,
                                })?;
                        let end_word =
                            transcript
                                .words
                                .get(end_index as usize)
                                .ok_or(EngineError::WordIndexOutOfRange {
                                    index: end_index,
                                    word_count,
                                })?;
                        let range = TimeRange::new(start_word.start, end_word.end)
                            .map_err(DocError::Time)?;
                        raw_kept.push(range);
                    }
                    TranscriptCutSpan::Silence { .. }
                    | TranscriptCutSpan::SilencesOver { .. } => {
                        return Err(EngineError::InvalidTranscriptCut {
                            reason: "keep_spans mode only accepts word spans",
                        });
                    }
                }
            }

            let kept_tr = coalesce_time_ranges(raw_kept)?;
            let tr_removed = complement_ranges(&kept_tr, Ticks::ZERO, transcript_duration)?;

            let mut kept_tl = Vec::with_capacity(kept_tr.len());
            for range in &kept_tr {
                let tl_start = timeline_offset
                    .checked_add(range.start)
                    .map_err(DocError::Time)?;
                let tl_end = timeline_offset
                    .checked_add(range.end)
                    .map_err(DocError::Time)?;
                if tl_end > timeline_duration {
                    return Err(EngineError::InvalidTranscriptCut {
                        reason: "kept transcript span exceeds timeline duration",
                    });
                }
                kept_tl.push(TimeRange::new(tl_start, tl_end).map_err(DocError::Time)?);
            }
            let tl_removed = complement_ranges(&kept_tl, Ticks::ZERO, timeline_duration)?;
            if tl_removed.is_empty() {
                return Err(EngineError::InvalidTranscriptCut {
                    reason: "transcript cut resolved to zero removable timeline ranges",
                });
            }
            (tr_removed, tl_removed)
        }
    };

    if timeline_removed_ranges.len() > MAX_TRANSCRIPT_CUT_SPANS.saturating_add(1) {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "compiled transcript cut exceeds maximum allowed range count",
        });
    }

    let mut total_removed_ticks = Ticks::ZERO;
    for range in &timeline_removed_ranges {
        let dur = range.duration().map_err(DocError::Time)?;
        total_removed_ticks = total_removed_ticks
            .checked_add(dur)
            .map_err(DocError::Time)?;
    }

    Ok(CompiledTranscriptCutPlan {
        timeline_removed_ranges,
        transcript_removed_ranges,
        total_removed_ticks,
    })
}

fn coalesce_time_ranges(mut ranges: Vec<TimeRange>) -> Result<Vec<TimeRange>, EngineError> {
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<TimeRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            let new_end = last.end.max(range.end);
            *last = TimeRange::new(last.start, new_end).map_err(DocError::Time)?;
            continue;
        }
        merged.push(range);
    }
    Ok(merged)
}

fn complement_ranges(
    kept: &[TimeRange],
    domain_start: Ticks,
    domain_end: Ticks,
) -> Result<Vec<TimeRange>, EngineError> {
    let mut removed = Vec::new();
    let mut cursor = domain_start;
    for range in kept {
        if range.start > cursor {
            removed.push(TimeRange::new(cursor, range.start).map_err(DocError::Time)?);
        }
        if range.end > cursor {
            cursor = range.end;
        }
    }
    if cursor < domain_end {
        removed.push(TimeRange::new(cursor, domain_end).map_err(DocError::Time)?);
    }
    Ok(removed)
}

fn build_updated_transcript_document(
    old_doc: &TranscriptDocument,
    transcript_removed_ranges: &[TimeRange],
) -> Result<(TranscriptDocument, Vec<TranscriptWord>), EngineError> {
    let mut new_words: Vec<TranscriptWord> = Vec::with_capacity(old_doc.words.len());
    let mut removed_words: Vec<TranscriptWord> = Vec::new();

    for word in &old_doc.words {
        let word_range = TimeRange::new(word.start, word.end).map_err(DocError::Time)?;
        let mut covered = false;
        for removed in transcript_removed_ranges {
            if removed.start <= word_range.start && word_range.end <= removed.end {
                covered = true;
                break;
            }
            if removed.intersects(word_range) {
                return Err(EngineError::InvalidTranscriptCut {
                    reason: "transcript cut boundary cannot split inside a single word",
                });
            }
        }
        if covered {
            removed_words.push(word.clone());
            continue;
        }

        let new_start =
            collapse_tick_across_removed_ranges(word.start, transcript_removed_ranges).map_err(
                |_| EngineError::InvalidTranscriptCut {
                    reason: "failed to remap transcript word start across removed ranges",
                },
            )?;
        let new_end = collapse_tick_across_removed_ranges(word.end, transcript_removed_ranges)
            .map_err(|_| EngineError::InvalidTranscriptCut {
                reason: "failed to remap transcript word end across removed ranges",
            })?;
        let next_idx = u32::try_from(new_words.len()).map_err(|_| {
            EngineError::InvalidTranscriptCut {
                reason: "updated transcript word index overflow",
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

    if new_words.is_empty() {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript cut cannot remove every word in the transcript",
        });
    }

    let updated = TranscriptDocument {
        schema_version: old_doc.schema_version,
        id: old_doc.id.clone(),
        source_media_id: old_doc.source_media_id.clone(),
        language: old_doc.language.clone(),
        words: new_words,
    };
    updated.validate()?;
    Ok((updated, removed_words))
}

fn build_track_clips_delta(
    track_id: &str,
    track_kind: TrackKind,
    transcript_id: &str,
    old_clips: &[Clip],
    new_clips: &[Clip],
    removed_ranges: &[TimeRange],
    transcript_removed_ranges: &[TimeRange],
) -> Result<TrackClipsDelta, EngineError> {
    let mut removed_clips = Vec::new();
    let mut inserted_clips = Vec::new();
    let mut new_cursor: usize = 0;

    for (old_idx, old_clip) in old_clips.iter().enumerate() {
        let mut shifted = old_clip.clone();
        shifted.timeline_in =
            collapse_tick_across_removed_ranges(old_clip.timeline_in, removed_ranges).map_err(
                |_| EngineError::InvalidTranscriptCut {
                    reason: "failed to collapse clip timeline_in across removed ranges",
                },
            )?;
        let timeline_invertible =
            expand_tick_across_removed_ranges(shifted.timeline_in, removed_ranges)
                .is_ok_and(|expanded| expanded == old_clip.timeline_in);

        let source_invertible =
            if track_kind == TrackKind::Caption && old_clip.media_id == transcript_id {
                shifted.source_in = collapse_tick_across_removed_ranges(
                    old_clip.source_in,
                    transcript_removed_ranges,
                )
                .map_err(|_| EngineError::InvalidTranscriptCut {
                    reason: "failed to collapse caption source_in across transcript_removed_ranges",
                })?;
                expand_tick_across_removed_ranges(shifted.source_in, transcript_removed_ranges)
                    .is_ok_and(|expanded| expanded == old_clip.source_in)
            } else {
                true
            };

        let matched_new_idx = if timeline_invertible && source_invertible {
            new_clips
                .get(new_cursor..)
                .and_then(|tail| tail.iter().position(|candidate| candidate == &shifted))
                .map(|rel| new_cursor.saturating_add(rel))
        } else {
            None
        };

        if let Some(target_new_idx) = matched_new_idx {
            for idx in new_cursor..target_new_idx {
                if let Some(clip) = new_clips.get(idx) {
                    inserted_clips.push(IndexedClip {
                        index: idx,
                        clip: clip.clone(),
                    });
                }
            }
            new_cursor = target_new_idx.saturating_add(1);
        } else {
            removed_clips.push(IndexedClip {
                index: old_idx,
                clip: old_clip.clone(),
            });
        }
    }

    for (idx, clip) in new_clips.iter().enumerate().skip(new_cursor) {
        inserted_clips.push(IndexedClip {
            index: idx,
            clip: clip.clone(),
        });
    }

    let delta = TrackClipsDelta {
        track_id: track_id.to_string(),
        removed_clips,
        inserted_clips,
    };
    delta
        .validate()
        .map_err(|_| EngineError::InvalidTranscriptCut {
            reason: "compiled track clips delta failed validation",
        })?;
    Ok(delta)
}

fn build_audio_track_clips_delta(
    track_id: &str,
    old_clips: &[AudioClip],
    new_clips: &[AudioClip],
    removed_ranges: &[TimeRange],
) -> Result<AudioTrackClipsDelta, EngineError> {
    let mut removed_clips = Vec::new();
    let mut inserted_clips = Vec::new();
    let mut new_cursor: usize = 0;

    for (old_idx, old_clip) in old_clips.iter().enumerate() {
        let mut shifted = old_clip.clone();
        shifted.timeline_in =
            collapse_tick_across_removed_ranges(old_clip.timeline_in, removed_ranges).map_err(
                |_| EngineError::InvalidTranscriptCut {
                    reason: "failed to collapse audio clip timeline_in across removed ranges",
                },
            )?;
        let timeline_invertible =
            expand_tick_across_removed_ranges(shifted.timeline_in, removed_ranges)
                .is_ok_and(|expanded| expanded == old_clip.timeline_in);

        let matched_new_idx = if timeline_invertible {
            new_clips
                .get(new_cursor..)
                .and_then(|tail| tail.iter().position(|candidate| candidate == &shifted))
                .map(|rel| new_cursor.saturating_add(rel))
        } else {
            None
        };

        if let Some(target_new_idx) = matched_new_idx {
            for idx in new_cursor..target_new_idx {
                if let Some(clip) = new_clips.get(idx) {
                    inserted_clips.push(IndexedAudioClip {
                        index: idx,
                        clip: clip.clone(),
                    });
                }
            }
            new_cursor = target_new_idx.saturating_add(1);
        } else {
            removed_clips.push(IndexedAudioClip {
                index: old_idx,
                clip: old_clip.clone(),
            });
        }
    }

    for (idx, clip) in new_clips.iter().enumerate().skip(new_cursor) {
        inserted_clips.push(IndexedAudioClip {
            index: idx,
            clip: clip.clone(),
        });
    }

    let delta = AudioTrackClipsDelta {
        track_id: track_id.to_string(),
        removed_clips,
        inserted_clips,
    };
    delta
        .validate()
        .map_err(|_| EngineError::InvalidTranscriptCut {
            reason: "compiled audio track clips delta failed validation",
        })?;
    Ok(delta)
}

pub(crate) fn apply_transcript_cut(
    project: &mut Project,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
    composition_id: String,
    transcript_id: String,
    mode: TranscriptCutMode,
    spans: Vec<TranscriptCutSpan>,
    timeline_offset: Option<Ticks>,
) -> Result<(DiffOp, DiffOp), EngineError> {
    let old_transcript_asset = project
        .transcripts
        .get(&transcript_id)
        .cloned()
        .ok_or_else(|| EngineError::NotFound {
            kind: "transcript",
            id: transcript_id.clone(),
        })?;
    let old_transcript_doc = transcript_docs
        .get(&transcript_id)
        .cloned()
        .ok_or_else(|| EngineError::NotFound {
            kind: "transcript_document",
            id: transcript_id.clone(),
        })?;
    old_transcript_doc.validate()?;

    if old_transcript_doc.id != old_transcript_asset.id
        || old_transcript_doc.language != old_transcript_asset.language
        || old_transcript_doc.words.len() != old_transcript_asset.word_count as usize
        || old_transcript_doc.duration() != old_transcript_asset.duration
    {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript document metadata diverged from registered TranscriptAsset",
        });
    }
    let rendered_old_doc = old_transcript_doc.to_json_pretty()?;
    if sha256_bytes(rendered_old_doc.as_bytes()) != old_transcript_asset.sha256 {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript document checksum does not match canonical TranscriptAsset sha256",
        });
    }

    // Reject cuts on a transcript asset shared by another timed composition's caption track so we
    // never leave another composition with out-of-bounds caption source intervals.
    for (other_comp_id, other_comp) in &project.compositions {
        if other_comp_id == &composition_id {
            continue;
        }
        if let CompositionKind::Timed { timeline } = &other_comp.body
            && timeline.tracks.iter().any(|track| {
                track.kind == TrackKind::Caption
                    && track.clips.iter().any(|clip| clip.media_id == transcript_id)
            })
        {
            return Err(EngineError::InvalidTranscriptCut {
                reason: "transcript asset is referenced by another composition; duplicate it before cutting",
            });
        }
    }

    let media_snapshot = project.media.clone();
    let old_transcripts_snapshot = project.transcripts.clone();
    let audio_tracks_snapshot = project.audio_tracks(&composition_id).to_vec();

    let (old_timeline_duration, timeline_tracks_snapshot, mut used_ids) = {
        let timeline = find_timeline_mut(project, &composition_id)?;
        let used_ids: BTreeSet<String> = timeline
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.id.clone()))
            .chain(
                audio_tracks_snapshot
                    .iter()
                    .flat_map(|t| t.clips.iter().map(|c| c.id.clone())),
            )
            .collect();
        (timeline.duration, timeline.tracks.clone(), used_ids)
    };

    let offset = timeline_offset.unwrap_or(Ticks::ZERO);
    let plan = compile_transcript_cut_plan(
        &old_transcript_doc,
        mode,
        &spans,
        offset,
        old_timeline_duration,
    )?;

    let new_timeline_duration = old_timeline_duration
        .checked_sub(plan.total_removed_ticks)
        .map_err(DocError::Time)?;
    if new_timeline_duration <= Ticks::ZERO {
        return Err(EngineError::InvalidTranscriptCut {
            reason: "transcript cut cannot reduce timeline duration to zero",
        });
    }

    let (new_transcript_doc, removed_words) =
        build_updated_transcript_document(&old_transcript_doc, &plan.transcript_removed_ranges)?;
    let rendered_new_doc = new_transcript_doc.to_json_pretty()?;
    if rendered_new_doc.len() > MAX_TRANSCRIPT_BYTES {
        return Err(EngineError::Doc(DocError::FileTooLarge {
            actual: rendered_new_doc.len() as u64,
            max: MAX_TRANSCRIPT_BYTES,
        }));
    }
    let new_word_count = u32::try_from(new_transcript_doc.words.len()).map_err(|_| {
        EngineError::InvalidTranscriptCut {
            reason: "updated transcript word count overflow",
        }
    })?;
    let new_transcript_asset = TranscriptAsset {
        id: old_transcript_asset.id.clone(),
        source_media_id: old_transcript_asset.source_media_id.clone(),
        language: old_transcript_asset.language.clone(),
        asset_path: old_transcript_asset.asset_path.clone(),
        sha256: sha256_bytes(rendered_new_doc.as_bytes()),
        size_bytes: rendered_new_doc.len() as u64,
        word_count: new_word_count,
        duration: new_transcript_doc.duration(),
    };
    new_transcript_asset.validate(&media_snapshot)?;

    let mut new_transcripts_snapshot = old_transcripts_snapshot.clone();
    new_transcripts_snapshot.insert(transcript_id.clone(), new_transcript_asset.clone());

    // Compile all timeline tracks (Video, Overlay, Caption) right-to-left using V2 ripple-delete primitives.
    let mut computed_tracks: Vec<(usize, Vec<Clip>, TrackClipsDelta)> =
        Vec::with_capacity(timeline_tracks_snapshot.len());
    for (track_idx, track) in timeline_tracks_snapshot.iter().enumerate() {
        let old_clips = track.clips.clone();
        let mut working_clips = old_clips.clone();

        for &range in plan.timeline_removed_ranges.iter().rev() {
            let removed_dur = range.duration().map_err(DocError::Time)?;
            working_clips = compute_ripple_deleted_clips_for_range(
                &working_clips,
                track.kind,
                range,
                removed_dur,
                &media_snapshot,
                &old_transcripts_snapshot,
                &mut used_ids,
            )?;
        }

        // Synchronize caption clips referencing `transcript_id` so their `source_in` remains aligned
        // with the updated `TranscriptDocument` word timestamps and `new_transcript_asset.duration`.
        if track.kind == TrackKind::Caption {
            for clip in &mut working_clips {
                if clip.media_id == transcript_id {
                    clip.source_in = collapse_tick_across_removed_ranges(
                        clip.source_in,
                        &plan.transcript_removed_ranges,
                    )
                    .map_err(|_| EngineError::InvalidTranscriptCut {
                        reason: "failed to remap caption clip source_in across removed ranges",
                    })?;
                    validate_clip_source_bounds(&SourceBoundsCheck {
                        clip_id: &clip.id,
                        track_kind: track.kind,
                        media: &media_snapshot,
                        transcripts: &new_transcripts_snapshot,
                        media_id: &clip.media_id,
                        duration: clip.duration,
                        source_in: clip.source_in,
                        playback_rate: clip.playback_rate,
                        require_video_duration: false,
                    })?;
                }
            }
        }

        for clip in &working_clips {
            let clip_range = clip.timeline_range()?;
            if clip_range.end > new_timeline_duration {
                return Err(EngineError::InvalidTranscriptCut {
                    reason: "resulting clip interval exceeds updated timeline duration",
                });
            }
        }

        let delta = build_track_clips_delta(
            &track.id,
            track.kind,
            &transcript_id,
            &old_clips,
            &working_clips,
            &plan.timeline_removed_ranges,
            &plan.transcript_removed_ranges,
        )?;
        computed_tracks.push((track_idx, working_clips, delta));
    }

    // Compile all explicit AudioTracks right-to-left using V2 audio ripple-delete primitives.
    let mut computed_audio_tracks: Vec<(usize, Vec<AudioClip>, AudioTrackClipsDelta)> =
        Vec::with_capacity(audio_tracks_snapshot.len());
    for (audio_idx, audio_track) in audio_tracks_snapshot.iter().enumerate() {
        let old_clips = audio_track.clips.clone();
        let mut working_clips = old_clips.clone();

        for &range in plan.timeline_removed_ranges.iter().rev() {
            let removed_dur = range.duration().map_err(DocError::Time)?;
            working_clips = compute_ripple_deleted_audio_clips_for_range(
                &working_clips,
                range,
                removed_dur,
                &media_snapshot,
                &mut used_ids,
            )?;
        }

        for clip in &working_clips {
            let clip_range = clip.timeline_range()?;
            if clip_range.end > new_timeline_duration {
                return Err(EngineError::InvalidTranscriptCut {
                    reason: "resulting audio clip interval exceeds updated timeline duration",
                });
            }
        }

        let delta = build_audio_track_clips_delta(
            &audio_track.id,
            &old_clips,
            &working_clips,
            &plan.timeline_removed_ranges,
        )?;
        computed_audio_tracks.push((audio_idx, working_clips, delta));
    }

    let (next_timed_shapes, timed_shape_transitions) = compute_ripple_timed_shape_transitions(
        project.timed_shapes(&composition_id),
        &plan.timeline_removed_ranges,
    )?;
    for shape in &next_timed_shapes {
        let _ = shape.validate(new_timeline_duration, &project.variables)?;
    }

    // All tracks, audio tracks, timed shapes, and transcript remapping validated cleanly; commit staged mutations.
    let mut track_deltas = Vec::with_capacity(computed_tracks.len());
    {
        let timeline = find_timeline_mut(project, &composition_id)?;
        timeline.duration = new_timeline_duration;
        for (track_idx, new_clips, delta) in computed_tracks {
            let track = timeline
                .tracks
                .get_mut(track_idx)
                .ok_or(EngineError::InvalidTranscriptCut {
                    reason: "target track disappeared during transcript cut",
                })?;
            track.clips = new_clips;
            track_deltas.push(delta);
        }
    }

    let mut audio_track_deltas = Vec::with_capacity(computed_audio_tracks.len());
    if !computed_audio_tracks.is_empty() {
        let audio_tracks = project
            .audio_tracks
            .get_mut(&composition_id)
            .ok_or(EngineError::InvalidTranscriptCut {
                reason: "composition audio tracks disappeared during transcript cut",
            })?;
        for (audio_idx, new_clips, delta) in computed_audio_tracks {
            let audio_track =
                audio_tracks
                    .get_mut(audio_idx)
                    .ok_or(EngineError::InvalidTranscriptCut {
                        reason: "target audio track disappeared during transcript cut",
                    })?;
            audio_track.clips = new_clips;
            audio_track_deltas.push(delta);
        }
    }

    if !timed_shape_transitions.is_empty() {
        if next_timed_shapes.is_empty() {
            let _ = project.timed_shapes.remove(&composition_id);
        } else {
            project
                .timed_shapes
                .insert(composition_id.clone(), next_timed_shapes);
        }
    }

    project
        .transcripts
        .insert(transcript_id.clone(), new_transcript_asset.clone());
    transcript_docs.insert(transcript_id.clone(), new_transcript_doc);

    Ok((
        DiffOp::TranscriptCutApplied {
            composition_id: composition_id.clone(),
            transcript_id: transcript_id.clone(),
            removed_ranges: plan.timeline_removed_ranges.clone(),
            transcript_removed_ranges: plan.transcript_removed_ranges.clone(),
            old_timeline_duration,
            new_timeline_duration,
            track_deltas: track_deltas.clone(),
            audio_track_deltas: audio_track_deltas.clone(),
            timed_shape_transitions: timed_shape_transitions.clone(),
            old_transcript_asset: Box::new(old_transcript_asset.clone()),
            new_transcript_asset: Box::new(new_transcript_asset.clone()),
            removed_words: removed_words.clone(),
            reverted: false,
        },
        DiffOp::TranscriptCutApplied {
            composition_id,
            transcript_id,
            removed_ranges: plan.timeline_removed_ranges,
            transcript_removed_ranges: plan.transcript_removed_ranges,
            old_timeline_duration: new_timeline_duration,
            new_timeline_duration: old_timeline_duration,
            track_deltas,
            audio_track_deltas,
            timed_shape_transitions,
            old_transcript_asset: Box::new(new_transcript_asset),
            new_transcript_asset: Box::new(old_transcript_asset),
            removed_words,
            reverted: true,
        },
    ))
}

pub(crate) struct TranscriptCutReplay<'a> {
    pub composition_id: &'a str,
    pub transcript_id: &'a str,
    pub removed_ranges: &'a [TimeRange],
    pub transcript_removed_ranges: &'a [TimeRange],
    pub old_timeline_duration: Ticks,
    pub new_timeline_duration: Ticks,
    pub track_deltas: &'a [TrackClipsDelta],
    pub audio_track_deltas: &'a [AudioTrackClipsDelta],
    pub timed_shape_transitions: &'a [TimedShapeTransition],
    pub old_transcript_asset: &'a TranscriptAsset,
    pub new_transcript_asset: &'a TranscriptAsset,
    pub removed_words: &'a [TranscriptWord],
    pub reverted: bool,
}

pub(crate) fn replay_transcript_cut_applied(
    project: &mut Project,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
    params: &TranscriptCutReplay<'_>,
) -> Result<(), EngineError> {
    let TranscriptCutReplay {
        composition_id,
        transcript_id,
        removed_ranges,
        transcript_removed_ranges,
        old_timeline_duration,
        new_timeline_duration,
        track_deltas,
        audio_track_deltas,
        timed_shape_transitions,
        old_transcript_asset,
        new_transcript_asset,
        removed_words,
        reverted,
    } = *params;

    // Pre-validate transcript asset, rebuilt transcript doc, timeline duration, and all tracks before mutating.
    let current_asset =
        project
            .transcripts
            .get(transcript_id)
            .ok_or(EngineError::CorruptHistory {
                reason: "cannot replay TranscriptCutApplied: transcript asset not found",
            })?;
    if current_asset != old_transcript_asset {
        return Err(EngineError::CorruptHistory {
            reason: "transcript asset diverged from undo history during TranscriptCutApplied replay",
        });
    }

    let current_doc =
        transcript_docs
            .get(transcript_id)
            .ok_or(EngineError::CorruptHistory {
                reason: "cannot replay TranscriptCutApplied: transcript document not loaded",
            })?;
    let rebuilt_doc = apply_transcript_words_delta(
        current_doc,
        transcript_removed_ranges,
        removed_words,
        reverted,
    )
    .map_err(|_| EngineError::CorruptHistory {
        reason: "transcript document diverged from undo history during TranscriptCutApplied replay",
    })?;
    let rendered = rebuilt_doc
        .to_json_pretty()
        .map_err(|_| EngineError::CorruptHistory {
            reason: "rebuilt transcript document failed serialization during replay",
        })?;
    if rebuilt_doc.words.len() != new_transcript_asset.word_count as usize
        || rebuilt_doc.duration() != new_transcript_asset.duration
        || sha256_bytes(rendered.as_bytes()) != new_transcript_asset.sha256
    {
        return Err(EngineError::CorruptHistory {
            reason: "rebuilt transcript document checksum diverged from TranscriptAsset during replay",
        });
    }

    let mut staged_tracks: Vec<(usize, Vec<Clip>)> = Vec::with_capacity(track_deltas.len());
    {
        let timeline =
            find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
                reason: "cannot replay TranscriptCutApplied: timed composition not found",
            })?;
        if timeline.duration != old_timeline_duration {
            return Err(EngineError::CorruptHistory {
                reason: "timeline duration diverged from undo history during TranscriptCutApplied replay",
            });
        }
        for delta in track_deltas {
            let track_idx = timeline
                .tracks
                .iter()
                .position(|t| t.id == delta.track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TranscriptCutApplied: track not found",
                })?;
            let track =
                timeline
                    .tracks
                    .get(track_idx)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay TranscriptCutApplied: track not found",
                    })?;
            let next_clips = apply_track_clips_delta(
                &track.clips,
                track.kind,
                transcript_id,
                removed_ranges,
                transcript_removed_ranges,
                delta,
                reverted,
            )
            .map_err(|_| EngineError::CorruptHistory {
                reason: "track clips diverged from undo history during TranscriptCutApplied replay",
            })?;
            staged_tracks.push((track_idx, next_clips));
        }
    }

    let mut staged_audio_tracks: Vec<(usize, Vec<AudioClip>)> =
        Vec::with_capacity(audio_track_deltas.len());
    if !audio_track_deltas.is_empty() {
        let audio_tracks =
            project
                .audio_tracks
                .get(composition_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TranscriptCutApplied: composition audio tracks not found",
                })?;
        for delta in audio_track_deltas {
            let audio_idx = audio_tracks
                .iter()
                .position(|t| t.id == delta.track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TranscriptCutApplied: audio track not found",
                })?;
            let audio_track =
                audio_tracks
                    .get(audio_idx)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay TranscriptCutApplied: audio track not found",
                    })?;
            let next_clips = apply_audio_track_clips_delta(
                &audio_track.clips,
                removed_ranges,
                delta,
                reverted,
            )
            .map_err(|_| EngineError::CorruptHistory {
                reason: "audio track clips diverged from undo history during TranscriptCutApplied replay",
            })?;
            staged_audio_tracks.push((audio_idx, next_clips));
        }
    }

    let staged_timed_shapes = if timed_shape_transitions.is_empty() {
        None
    } else {
        let next_shapes = apply_timed_shape_transitions(
            project.timed_shapes(composition_id),
            timed_shape_transitions,
            reverted,
        )
        .map_err(|_| EngineError::CorruptHistory {
            reason: "timed shapes diverged from undo history during TranscriptCutApplied replay",
        })?;
        for shape in &next_shapes {
            let _ = shape.validate(new_timeline_duration, &project.variables)?;
        }
        Some(next_shapes)
    };

    // Apply all validated mutations atomically.
    {
        let timeline =
            find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
                reason: "cannot replay TranscriptCutApplied: timed composition not found",
            })?;
        timeline.duration = new_timeline_duration;
        for (track_idx, next_clips) in staged_tracks {
            let track =
                timeline
                    .tracks
                    .get_mut(track_idx)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay TranscriptCutApplied: track not found",
                    })?;
            track.clips = next_clips;
        }
    }

    if !staged_audio_tracks.is_empty() {
        let audio_tracks = project
            .audio_tracks
            .get_mut(composition_id)
            .ok_or(EngineError::CorruptHistory {
                reason: "cannot replay TranscriptCutApplied: composition audio tracks not found",
            })?;
        for (audio_idx, next_clips) in staged_audio_tracks {
            let audio_track =
                audio_tracks
                    .get_mut(audio_idx)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay TranscriptCutApplied: audio track not found",
                    })?;
            audio_track.clips = next_clips;
        }
    }

    if let Some(next_shapes) = staged_timed_shapes {
        if next_shapes.is_empty() {
            let _ = project.timed_shapes.remove(composition_id);
        } else {
            project
                .timed_shapes
                .insert(composition_id.to_string(), next_shapes);
        }
    }

    project
        .transcripts
        .insert(transcript_id.to_string(), new_transcript_asset.clone());
    transcript_docs.insert(transcript_id.to_string(), rebuilt_doc);
    Ok(())
}
