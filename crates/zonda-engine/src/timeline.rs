use std::collections::{BTreeMap, BTreeSet};

use zonda_doc::{
    AudioClip, Clip, Composition, CompositionKind, DocError, MAX_AUDIO_CLIPS_PER_TRACK, MediaKind,
    Project, SmartMedia, TimedShapeLayer, Timeline, Track, TrackKind, TranscriptAsset,
};
use zonda_proto::{
    AudioTrackClipsTransition, DiffOp, RippleDeleteTarget, TimedShapeTransition,
    TrackClipsTransition, apply_timed_shape_transitions,
};
use zonda_time::{Rational, Ticks, TimeError, TimeRange};

use crate::error::EngineError;

pub(crate) fn find_timeline_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Timeline, EngineError> {
    let composition = project
        .compositions
        .get_mut(composition_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "composition",
            id: composition_id.to_string(),
        })?;
    let Composition {
        id: _,
        name: _,
        body,
    } = composition;
    match body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(EngineError::InvalidTimelineEdit {
            reason: "timeline edit commands require a timed composition",
        }),
    }
}

fn find_track_index(timeline: &Timeline, track_id: &str) -> Result<usize, EngineError> {
    timeline
        .tracks
        .iter()
        .position(|track| track.id == track_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "track",
            id: track_id.to_string(),
        })
}

fn find_clip_index(track: &Track, clip_id: &str) -> Result<usize, EngineError> {
    track
        .clips
        .iter()
        .position(|clip| clip.id == clip_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "clip",
            id: clip_id.to_string(),
        })
}

pub(crate) struct SourceBoundsCheck<'a> {
    pub(crate) clip_id: &'a str,
    pub(crate) track_kind: TrackKind,
    pub(crate) media: &'a BTreeMap<String, SmartMedia>,
    pub(crate) transcripts: &'a BTreeMap<String, TranscriptAsset>,
    pub(crate) media_id: &'a str,
    pub(crate) duration: Ticks,
    pub(crate) source_in: Ticks,
    pub(crate) playback_rate: Rational,
    pub(crate) require_video_duration: bool,
}

pub(crate) fn validate_clip_source_bounds(
    check: &SourceBoundsCheck<'_>,
) -> Result<(), EngineError> {
    let SourceBoundsCheck {
        clip_id,
        track_kind,
        media,
        transcripts,
        media_id,
        duration,
        source_in,
        playback_rate,
        require_video_duration,
    } = *check;
    if source_in < Ticks::ZERO {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "source_in cannot be negative",
        });
    }
    if duration <= Ticks::ZERO {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "clip duration must be strictly positive",
        });
    }
    if !playback_rate.is_positive() {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "playback_rate must be strictly positive",
        });
    }

    let scaled_dur = duration
        .checked_mul_rational(playback_rate)
        .map_err(DocError::Time)?;
    if scaled_dur <= Ticks::ZERO {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "source_out must be strictly greater than source_in",
        });
    }
    let source_out = source_in.checked_add(scaled_dur).map_err(DocError::Time)?;
    if source_out <= source_in {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "source_out must be strictly greater than source_in",
        });
    }

    match track_kind {
        TrackKind::Video => {
            let Some(asset) = media.get(media_id) else {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: media_id.to_string(),
                }));
            };
            if asset.kind != MediaKind::Video {
                return Err(EngineError::InvalidTimelineEdit {
                    reason: "video track clip must reference video SmartMedia",
                });
            }
            match asset.duration {
                Some(media_duration) => {
                    // Exact i128 rational inequality:
                    // source_in + duration * (num / den) <= media_duration
                    let den = i128::from(playback_rate.den());
                    let lhs = i128::from(source_in.as_i64())
                        .checked_mul(den)
                        .and_then(|s| {
                            i128::from(duration.as_i64())
                                .checked_mul(i128::from(playback_rate.num()))
                                .and_then(|d| s.checked_add(d))
                        })
                        .ok_or(DocError::Time(TimeError::Overflow))?;
                    let rhs = i128::from(media_duration.as_i64())
                        .checked_mul(den)
                        .ok_or(DocError::Time(TimeError::Overflow))?;
                    if lhs > rhs {
                        return Err(EngineError::SourceBoundsOutOfRange {
                            clip_id: clip_id.to_string(),
                            reason: "source_out exceeds media_duration",
                        });
                    }
                }
                None if require_video_duration => {
                    return Err(EngineError::SourceBoundsOutOfRange {
                        clip_id: clip_id.to_string(),
                        reason: "video SmartMedia must declare duration to validate trim source bounds",
                    });
                }
                None => {}
            }
        }
        TrackKind::Overlay => {
            let Some(asset) = media.get(media_id) else {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: media_id.to_string(),
                }));
            };
            if asset.kind != MediaKind::Image {
                return Err(EngineError::InvalidTimelineEdit {
                    reason: "overlay track clip must reference image SmartMedia",
                });
            }
        }
        TrackKind::Caption => {
            let Some(transcript) = transcripts.get(media_id) else {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "transcript",
                    id: media_id.to_string(),
                }));
            };
            if transcript.duration > Ticks::ZERO {
                let den = i128::from(playback_rate.den());
                let lhs = i128::from(source_in.as_i64())
                    .checked_mul(den)
                    .and_then(|s| {
                        i128::from(duration.as_i64())
                            .checked_mul(i128::from(playback_rate.num()))
                            .and_then(|d| s.checked_add(d))
                    })
                    .ok_or(DocError::Time(TimeError::Overflow))?;
                let rhs = i128::from(transcript.duration.as_i64())
                    .checked_mul(den)
                    .ok_or(DocError::Time(TimeError::Overflow))?;
                if lhs > rhs {
                    return Err(EngineError::SourceBoundsOutOfRange {
                        clip_id: clip_id.to_string(),
                        reason: "source_out exceeds transcript duration",
                    });
                }
            }
        }
    }

    Ok(())
}

fn exact_scaled_ticks(delta: Ticks, rate: Rational) -> Result<Ticks, EngineError> {
    let numerator = i128::from(delta.as_i64())
        .checked_mul(i128::from(rate.num()))
        .ok_or(DocError::Time(TimeError::Overflow))?;
    let denominator = i128::from(rate.den());
    if denominator == 0 {
        return Err(EngineError::Doc(DocError::Time(TimeError::ZeroDenominator)));
    }
    if numerator % denominator != 0 {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "edit boundary does not align to an exact integer source tick for clip playback_rate",
        });
    }
    let quotient = numerator / denominator;
    let ticks = i64::try_from(quotient).map_err(|_| DocError::Time(TimeError::Overflow))?;
    Ok(Ticks::new(ticks))
}

fn check_track_overlap(
    track: &Track,
    moving_clip_id: &str,
    candidate_range: TimeRange,
) -> Result<(), EngineError> {
    for existing in &track.clips {
        if existing.id == moving_clip_id {
            continue;
        }
        let existing_range = existing.timeline_range()?;
        if existing_range.intersects(candidate_range) {
            return Err(EngineError::ClipOverlap {
                track_id: track.id.clone(),
                clip_id: moving_clip_id.to_string(),
                conflicting_clip_id: existing.id.clone(),
            });
        }
    }
    Ok(())
}

pub(crate) fn apply_trim_clip(
    project: &mut Project,
    composition_id: String,
    track_id: String,
    clip_id: String,
    timeline_in: Ticks,
    duration: Ticks,
    source_in: Ticks,
) -> Result<(DiffOp, DiffOp), EngineError> {
    let new_range =
        TimeRange::from_start_duration(timeline_in, duration).map_err(DocError::Time)?;
    if timeline_in < Ticks::ZERO || duration <= Ticks::ZERO {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "trim requires non-negative timeline_in and strictly positive duration",
        });
    }

    let media_snapshot = project.media.clone();
    let transcripts_snapshot = project.transcripts.clone();
    let timeline = find_timeline_mut(project, &composition_id)?;
    if new_range.end > timeline.duration {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "trimmed clip interval exceeds timeline duration",
        });
    }

    let track_idx = find_track_index(timeline, &track_id)?;
    let track = timeline
        .tracks
        .get_mut(track_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "track",
            id: track_id.clone(),
        })?;
    let track_kind = track.kind;
    let clip_idx = find_clip_index(track, &clip_id)?;

    let (old_timeline_in, old_duration, old_source_in, media_id, playback_rate) = {
        let clip = track
            .clips
            .get(clip_idx)
            .ok_or_else(|| EngineError::NotFound {
                kind: "clip",
                id: clip_id.clone(),
            })?;
        (
            clip.timeline_in,
            clip.duration,
            clip.source_in,
            clip.media_id.clone(),
            clip.playback_rate,
        )
    };

    validate_clip_source_bounds(&SourceBoundsCheck {
        clip_id: &clip_id,
        track_kind,
        media: &media_snapshot,
        transcripts: &transcripts_snapshot,
        media_id: &media_id,
        duration,
        source_in,
        playback_rate,
        require_video_duration: true,
    })?;
    check_track_overlap(track, &clip_id, new_range)?;

    let clip = track
        .clips
        .get_mut(clip_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "clip",
            id: clip_id.clone(),
        })?;
    clip.timeline_in = timeline_in;
    clip.duration = duration;
    clip.source_in = source_in;

    Ok((
        DiffOp::ClipTrimmed {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            old_timeline_in,
            old_duration,
            old_source_in,
            new_timeline_in: timeline_in,
            new_duration: duration,
            new_source_in: source_in,
        },
        DiffOp::ClipTrimmed {
            composition_id,
            track_id,
            clip_id,
            old_timeline_in: timeline_in,
            old_duration: duration,
            old_source_in: source_in,
            new_timeline_in: old_timeline_in,
            new_duration: old_duration,
            new_source_in: old_source_in,
        },
    ))
}

pub(crate) fn apply_split_clip(
    project: &mut Project,
    composition_id: String,
    track_id: String,
    clip_id: String,
    split_at: Ticks,
    new_clip_id: String,
    new_clip_name: Option<String>,
) -> Result<(DiffOp, DiffOp), EngineError> {
    let media_snapshot = project.media.clone();
    let transcripts_snapshot = project.transcripts.clone();
    // Clip IDs must be unique across all video/overlay/caption tracks AND audio tracks.
    for audio_track in project.audio_tracks(&composition_id) {
        if audio_track.clips.iter().any(|c| c.id == new_clip_id) {
            return Err(EngineError::DuplicateId {
                kind: "clip",
                id: new_clip_id,
            });
        }
    }
    let timeline = find_timeline_mut(project, &composition_id)?;

    // Clip IDs must be unique across all tracks in the timeline.
    for track in &timeline.tracks {
        if track.clips.iter().any(|c| c.id == new_clip_id) {
            return Err(EngineError::DuplicateId {
                kind: "clip",
                id: new_clip_id,
            });
        }
    }

    let track_idx = find_track_index(timeline, &track_id)?;
    let track = timeline
        .tracks
        .get_mut(track_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "track",
            id: track_id.clone(),
        })?;
    let track_kind = track.kind;
    let clip_idx = find_clip_index(track, &clip_id)?;

    let original = track
        .clips
        .get(clip_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "clip",
            id: clip_id.clone(),
        })?
        .clone();

    let clip_range = original.timeline_range()?;
    if split_at <= clip_range.start || split_at >= clip_range.end {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "split_at must lie strictly inside clip timeline interval",
        });
    }

    let left_duration = split_at
        .checked_sub(clip_range.start)
        .map_err(DocError::Time)?;
    let right_duration = clip_range
        .end
        .checked_sub(split_at)
        .map_err(DocError::Time)?;

    let source_advance = exact_scaled_ticks(left_duration, original.playback_rate)?;
    if source_advance <= Ticks::ZERO {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "left split segment must span at least one source tick",
        });
    }
    let right_source_in = original
        .source_in
        .checked_add(source_advance)
        .map_err(DocError::Time)?;

    validate_clip_source_bounds(&SourceBoundsCheck {
        clip_id: &clip_id,
        track_kind,
        media: &media_snapshot,
        transcripts: &transcripts_snapshot,
        media_id: &original.media_id,
        duration: left_duration,
        source_in: original.source_in,
        playback_rate: original.playback_rate,
        require_video_duration: false,
    })?;
    validate_clip_source_bounds(&SourceBoundsCheck {
        clip_id: &new_clip_id,
        track_kind,
        media: &media_snapshot,
        transcripts: &transcripts_snapshot,
        media_id: &original.media_id,
        duration: right_duration,
        source_in: right_source_in,
        playback_rate: original.playback_rate,
        require_video_duration: false,
    })?;

    let right_clip = Clip {
        id: new_clip_id.clone(),
        name: new_clip_name.unwrap_or_else(|| original.name.clone()),
        media_id: original.media_id.clone(),
        timeline_in: split_at,
        duration: right_duration,
        source_in: right_source_in,
        playback_rate: original.playback_rate,
        opacity: original.opacity,
        transform: original.transform,
    };

    let old_duration = original.duration;
    let left_clip = track
        .clips
        .get_mut(clip_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "clip",
            id: clip_id.clone(),
        })?;
    left_clip.duration = left_duration;
    track
        .clips
        .insert(clip_idx.saturating_add(1), right_clip.clone());

    Ok((
        DiffOp::ClipSplit {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            clip_index: clip_idx,
            old_duration,
            left_duration,
            right_clip,
        },
        DiffOp::ClipSplitReverted {
            composition_id,
            track_id,
            clip_id,
            clip_index: clip_idx,
            left_duration,
            restored_duration: old_duration,
            right_clip_id: new_clip_id,
        },
    ))
}

pub(crate) fn apply_move_clip(
    project: &mut Project,
    composition_id: String,
    track_id: String,
    clip_id: String,
    target_track_id: Option<String>,
    new_timeline_in: Ticks,
) -> Result<(DiffOp, DiffOp), EngineError> {
    if new_timeline_in < Ticks::ZERO {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "new_timeline_in cannot be negative",
        });
    }

    let media_snapshot = project.media.clone();
    let transcripts_snapshot = project.transcripts.clone();
    let timeline = find_timeline_mut(project, &composition_id)?;

    let from_track_idx = find_track_index(timeline, &track_id)?;
    let to_track_id = target_track_id.unwrap_or_else(|| track_id.clone());
    let to_track_idx = find_track_index(timeline, &to_track_id)?;

    let (from_track_kind, from_index, old_timeline_in, clip_duration, media_id) = {
        let from_track =
            timeline
                .tracks
                .get(from_track_idx)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
        let from_index = find_clip_index(from_track, &clip_id)?;
        let clip = from_track
            .clips
            .get(from_index)
            .ok_or_else(|| EngineError::NotFound {
                kind: "clip",
                id: clip_id.clone(),
            })?;
        (
            from_track.kind,
            from_index,
            clip.timeline_in,
            clip.duration,
            clip.media_id.clone(),
        )
    };

    let target_track = timeline
        .tracks
        .get(to_track_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "track",
            id: to_track_id.clone(),
        })?;
    if from_track_kind != target_track.kind {
        return Err(EngineError::IncompatibleTrackKind {
            clip_id,
            target_track_id: to_track_id,
        });
    }
    match target_track.kind {
        TrackKind::Video => {
            let Some(asset) = media_snapshot.get(&media_id) else {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: media_id,
                }));
            };
            if asset.kind != MediaKind::Video {
                return Err(EngineError::IncompatibleTrackKind {
                    clip_id,
                    target_track_id: to_track_id,
                });
            }
        }
        TrackKind::Overlay => {
            let Some(asset) = media_snapshot.get(&media_id) else {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: media_id,
                }));
            };
            if asset.kind != MediaKind::Image {
                return Err(EngineError::IncompatibleTrackKind {
                    clip_id,
                    target_track_id: to_track_id,
                });
            }
        }
        TrackKind::Caption => {
            if !transcripts_snapshot.contains_key(&media_id) {
                return Err(EngineError::Doc(DocError::MissingReference {
                    kind: "transcript",
                    id: media_id,
                }));
            }
        }
    }

    let new_range =
        TimeRange::from_start_duration(new_timeline_in, clip_duration).map_err(DocError::Time)?;
    if new_range.end > timeline.duration {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "moved clip interval exceeds timeline duration",
        });
    }

    check_track_overlap(target_track, &clip_id, new_range)?;

    let mut moved_clip = {
        let from_track =
            timeline
                .tracks
                .get_mut(from_track_idx)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
        from_track.clips.remove(from_index)
    };
    moved_clip.timeline_in = new_timeline_in;

    let to_track = timeline
        .tracks
        .get_mut(to_track_idx)
        .ok_or_else(|| EngineError::NotFound {
            kind: "track",
            id: to_track_id.clone(),
        })?;
    let to_index = to_track
        .clips
        .iter()
        .position(|existing| existing.timeline_in > new_timeline_in)
        .unwrap_or(to_track.clips.len());
    to_track.clips.insert(to_index, moved_clip);

    Ok((
        DiffOp::ClipMoved {
            composition_id: composition_id.clone(),
            from_track_id: track_id.clone(),
            from_index,
            to_track_id: to_track_id.clone(),
            to_index,
            clip_id: clip_id.clone(),
            old_timeline_in,
            new_timeline_in,
        },
        DiffOp::ClipMoved {
            composition_id,
            from_track_id: to_track_id,
            from_index: to_index,
            to_track_id: track_id,
            to_index: from_index,
            clip_id,
            old_timeline_in: new_timeline_in,
            new_timeline_in: old_timeline_in,
        },
    ))
}

fn generate_unique_ripple_clip_id(base_id: &str, used_ids: &mut BTreeSet<String>) -> String {
    let first = format!("{base_id}-r");
    if used_ids.insert(first.clone()) {
        return first;
    }
    let mut suffix: u64 = 2;
    loop {
        let candidate = format!("{base_id}-r{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

pub(crate) fn compute_ripple_deleted_clips_for_range(
    clips: &[Clip],
    track_kind: TrackKind,
    range: TimeRange,
    removed_dur: Ticks,
    media: &BTreeMap<String, SmartMedia>,
    transcripts: &BTreeMap<String, TranscriptAsset>,
    used_ids: &mut BTreeSet<String>,
) -> Result<Vec<Clip>, EngineError> {
    let mut out = Vec::with_capacity(clips.len());

    for clip in clips {
        let clip_range = clip.timeline_range()?;

        // 1. Strictly upstream: unaffected.
        if clip_range.end <= range.start {
            out.push(clip.clone());
            continue;
        }

        // 2. Strictly downstream: shift left by exact removed_dur.
        if clip_range.start >= range.end {
            let shifted_start = clip_range
                .start
                .checked_sub(removed_dur)
                .map_err(DocError::Time)?;
            if shifted_start < Ticks::ZERO {
                return Err(EngineError::InvalidTimelineEdit {
                    reason: "ripple delete shift produced negative timeline_in",
                });
            }
            let mut shifted = clip.clone();
            shifted.timeline_in = shifted_start;
            out.push(shifted);
            continue;
        }

        // 3. Completely covered by deleted range: removed.
        if clip_range.start >= range.start && clip_range.end <= range.end {
            continue;
        }

        // 4. Left-edge partial overlap: keep [clip_start, range.start).
        if clip_range.start < range.start && clip_range.end <= range.end {
            let new_dur = range
                .start
                .checked_sub(clip_range.start)
                .map_err(DocError::Time)?;
            validate_clip_source_bounds(&SourceBoundsCheck {
                clip_id: &clip.id,
                track_kind,
                media,
                transcripts,
                media_id: &clip.media_id,
                duration: new_dur,
                source_in: clip.source_in,
                playback_rate: clip.playback_rate,
                require_video_duration: false,
            })?;
            let mut trimmed = clip.clone();
            trimmed.duration = new_dur;
            out.push(trimmed);
            continue;
        }

        // 5. Right-edge partial overlap: keep tail [range.end, clip_end) shifted to range.start.
        if clip_range.start >= range.start && clip_range.end > range.end {
            let cut_head = range
                .end
                .checked_sub(clip_range.start)
                .map_err(DocError::Time)?;
            let remaining_dur = clip_range
                .end
                .checked_sub(range.end)
                .map_err(DocError::Time)?;
            let source_advance = exact_scaled_ticks(cut_head, clip.playback_rate)?;
            let new_source_in = clip
                .source_in
                .checked_add(source_advance)
                .map_err(DocError::Time)?;
            validate_clip_source_bounds(&SourceBoundsCheck {
                clip_id: &clip.id,
                track_kind,
                media,
                transcripts,
                media_id: &clip.media_id,
                duration: remaining_dur,
                source_in: new_source_in,
                playback_rate: clip.playback_rate,
                require_video_duration: false,
            })?;
            let mut trimmed = clip.clone();
            trimmed.timeline_in = range.start;
            trimmed.duration = remaining_dur;
            trimmed.source_in = new_source_in;
            out.push(trimmed);
            continue;
        }

        // 6. Clip straddles the entire deleted range: split around [range.start, range.end) and close gap.
        let left_dur = range
            .start
            .checked_sub(clip_range.start)
            .map_err(DocError::Time)?;
        let right_dur = clip_range
            .end
            .checked_sub(range.end)
            .map_err(DocError::Time)?;
        let skip_from_clip_start = range
            .end
            .checked_sub(clip_range.start)
            .map_err(DocError::Time)?;
        let source_advance = exact_scaled_ticks(skip_from_clip_start, clip.playback_rate)?;
        let right_source_in = clip
            .source_in
            .checked_add(source_advance)
            .map_err(DocError::Time)?;

        validate_clip_source_bounds(&SourceBoundsCheck {
            clip_id: &clip.id,
            track_kind,
            media,
            transcripts,
            media_id: &clip.media_id,
            duration: left_dur,
            source_in: clip.source_in,
            playback_rate: clip.playback_rate,
            require_video_duration: false,
        })?;
        let right_id = generate_unique_ripple_clip_id(&clip.id, used_ids);
        validate_clip_source_bounds(&SourceBoundsCheck {
            clip_id: &right_id,
            track_kind,
            media,
            transcripts,
            media_id: &clip.media_id,
            duration: right_dur,
            source_in: right_source_in,
            playback_rate: clip.playback_rate,
            require_video_duration: false,
        })?;

        let mut left_piece = clip.clone();
        left_piece.duration = left_dur;

        let mut right_piece = clip.clone();
        right_piece.id = right_id;
        right_piece.timeline_in = range.start;
        right_piece.duration = right_dur;
        right_piece.source_in = right_source_in;

        out.push(left_piece);
        out.push(right_piece);
    }

    Ok(out)
}

pub(crate) fn validate_audio_clip_source_bounds(
    clip_id: &str,
    media: &BTreeMap<String, SmartMedia>,
    media_id: &str,
    duration: Ticks,
    source_in: Ticks,
    playback_rate: Rational,
) -> Result<(), EngineError> {
    if duration <= Ticks::ZERO || source_in < Ticks::ZERO {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "source_in must be >= 0 and duration must be > 0",
        });
    }
    if !playback_rate.is_positive() {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "clip playback_rate must be strictly positive",
        });
    }
    let scaled_dur = duration
        .checked_mul_rational(playback_rate)
        .map_err(DocError::Time)?;
    if scaled_dur <= Ticks::ZERO {
        return Err(EngineError::SourceBoundsOutOfRange {
            clip_id: clip_id.to_string(),
            reason: "source span must be strictly positive",
        });
    }
    let _ = source_in.checked_add(scaled_dur).map_err(DocError::Time)?;

    let Some(asset) = media.get(media_id) else {
        return Err(EngineError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: media_id.to_string(),
        }));
    };
    match asset.kind {
        MediaKind::Audio | MediaKind::Video => {}
        MediaKind::Image | MediaKind::Font => {
            return Err(EngineError::InvalidTimelineEdit {
                reason: "audio track clip must reference audio or video SmartMedia",
            });
        }
    }
    if let Some(media_duration) = asset.duration {
        let den = i128::from(playback_rate.den());
        let lhs = i128::from(source_in.as_i64())
            .checked_mul(den)
            .and_then(|s| {
                i128::from(duration.as_i64())
                    .checked_mul(i128::from(playback_rate.num()))
                    .and_then(|d| s.checked_add(d))
            })
            .ok_or(DocError::Time(TimeError::Overflow))?;
        let rhs = i128::from(media_duration.as_i64())
            .checked_mul(den)
            .ok_or(DocError::Time(TimeError::Overflow))?;
        if lhs > rhs {
            return Err(EngineError::SourceBoundsOutOfRange {
                clip_id: clip_id.to_string(),
                reason: "source_out exceeds media_duration",
            });
        }
    }
    Ok(())
}

pub(crate) fn compute_ripple_deleted_audio_clips_for_range(
    clips: &[AudioClip],
    range: TimeRange,
    removed_dur: Ticks,
    media: &BTreeMap<String, SmartMedia>,
    used_ids: &mut BTreeSet<String>,
) -> Result<Vec<AudioClip>, EngineError> {
    let mut out = Vec::with_capacity(clips.len());

    for clip in clips {
        let clip_range = clip.timeline_range()?;

        // 1. Strictly upstream: unaffected.
        if clip_range.end <= range.start {
            out.push(clip.clone());
            continue;
        }

        // 2. Strictly downstream: shift left by exact removed_dur.
        if clip_range.start >= range.end {
            let shifted_start = clip_range
                .start
                .checked_sub(removed_dur)
                .map_err(DocError::Time)?;
            if shifted_start < Ticks::ZERO {
                return Err(EngineError::InvalidTimelineEdit {
                    reason: "ripple delete shift produced negative timeline_in",
                });
            }
            let mut shifted = clip.clone();
            shifted.timeline_in = shifted_start;
            out.push(shifted);
            continue;
        }

        // 3. Completely covered by deleted range: removed.
        if clip_range.start >= range.start && clip_range.end <= range.end {
            continue;
        }

        // 4. Left-edge partial overlap: keep [clip_start, range.start).
        if clip_range.start < range.start && clip_range.end <= range.end {
            let new_dur = range
                .start
                .checked_sub(clip_range.start)
                .map_err(DocError::Time)?;
            validate_audio_clip_source_bounds(
                &clip.id,
                media,
                &clip.media_id,
                new_dur,
                clip.source_in,
                clip.playback_rate,
            )?;
            let mut trimmed = clip.clone();
            trimmed.duration = new_dur;
            out.push(trimmed);
            continue;
        }

        // 5. Right-edge partial overlap: keep tail [range.end, clip_end) shifted to range.start.
        if clip_range.start >= range.start && clip_range.end > range.end {
            let cut_head = range
                .end
                .checked_sub(clip_range.start)
                .map_err(DocError::Time)?;
            let remaining_dur = clip_range
                .end
                .checked_sub(range.end)
                .map_err(DocError::Time)?;
            let source_advance = exact_scaled_ticks(cut_head, clip.playback_rate)?;
            let new_source_in = clip
                .source_in
                .checked_add(source_advance)
                .map_err(DocError::Time)?;
            validate_audio_clip_source_bounds(
                &clip.id,
                media,
                &clip.media_id,
                remaining_dur,
                new_source_in,
                clip.playback_rate,
            )?;
            let mut trimmed = clip.clone();
            trimmed.timeline_in = range.start;
            trimmed.duration = remaining_dur;
            trimmed.source_in = new_source_in;
            out.push(trimmed);
            continue;
        }

        // 6. Clip straddles the entire deleted range: split around [range.start, range.end) and close gap.
        let left_dur = range
            .start
            .checked_sub(clip_range.start)
            .map_err(DocError::Time)?;
        let right_dur = clip_range
            .end
            .checked_sub(range.end)
            .map_err(DocError::Time)?;
        let skip_from_clip_start = range
            .end
            .checked_sub(clip_range.start)
            .map_err(DocError::Time)?;
        let source_advance = exact_scaled_ticks(skip_from_clip_start, clip.playback_rate)?;
        let right_source_in = clip
            .source_in
            .checked_add(source_advance)
            .map_err(DocError::Time)?;

        validate_audio_clip_source_bounds(
            &clip.id,
            media,
            &clip.media_id,
            left_dur,
            clip.source_in,
            clip.playback_rate,
        )?;
        let right_id = generate_unique_ripple_clip_id(&clip.id, used_ids);
        validate_audio_clip_source_bounds(
            &right_id,
            media,
            &clip.media_id,
            right_dur,
            right_source_in,
            clip.playback_rate,
        )?;

        let mut left_piece = clip.clone();
        left_piece.duration = left_dur;

        let mut right_piece = clip.clone();
        right_piece.id = right_id;
        right_piece.timeline_in = range.start;
        right_piece.duration = right_dur;
        right_piece.source_in = right_source_in;

        out.push(left_piece);
        out.push(right_piece);
    }

    if out.len() > MAX_AUDIO_CLIPS_PER_TRACK {
        return Err(EngineError::InvalidTimelineEdit {
            reason: "ripple delete exceeded maximum allowed clips on audio track",
        });
    }

    Ok(out)
}

pub(crate) fn compute_ripple_timed_shape_transitions(
    shapes: &[TimedShapeLayer],
    removed_ranges: &[TimeRange],
) -> Result<(Vec<TimedShapeLayer>, Vec<TimedShapeTransition>), EngineError> {
    if removed_ranges.is_empty() || shapes.is_empty() {
        return Ok((shapes.to_vec(), Vec::new()));
    }

    let mut updates: Vec<(usize, TimedShapeLayer, TimedShapeLayer)> = Vec::new();
    let mut removals: Vec<(usize, TimedShapeLayer)> = Vec::new();

    for (idx, shape) in shapes.iter().enumerate() {
        let shape_start = shape.timeline_in;
        let shape_end = shape_start
            .checked_add(shape.duration)
            .map_err(DocError::Time)?;
        let mut before_ticks = Ticks::ZERO;
        let mut overlap_ticks = Ticks::ZERO;
        for range in removed_ranges {
            if range.start < shape_start {
                let before_end = range.end.min(shape_start);
                let delta = before_end
                    .checked_sub(range.start)
                    .map_err(DocError::Time)?;
                before_ticks = before_ticks.checked_add(delta).map_err(DocError::Time)?;
            }
            let ov_start = range.start.max(shape_start);
            let ov_end = range.end.min(shape_end);
            if ov_end > ov_start {
                let ov = ov_end.checked_sub(ov_start).map_err(DocError::Time)?;
                overlap_ticks = overlap_ticks.checked_add(ov).map_err(DocError::Time)?;
            }
        }
        let new_start = shape_start
            .checked_sub(before_ticks)
            .map_err(DocError::Time)?;
        let new_dur = shape
            .duration
            .checked_sub(overlap_ticks)
            .map_err(DocError::Time)?;
        if new_dur <= Ticks::ZERO {
            if shape.locked {
                return Err(EngineError::LayerLocked {
                    layer_id: shape.id.clone(),
                });
            }
            removals.push((idx, shape.clone()));
        } else if new_start != shape.timeline_in || new_dur != shape.duration {
            if shape.locked {
                return Err(EngineError::LayerLocked {
                    layer_id: shape.id.clone(),
                });
            }
            let mut updated = shape.clone();
            updated.timeline_in = new_start;
            updated.duration = new_dur;
            updates.push((idx, shape.clone(), updated));
        }
    }

    if updates.is_empty() && removals.is_empty() {
        return Ok((shapes.to_vec(), Vec::new()));
    }

    let mut next_shapes = shapes.to_vec();
    let mut transitions = Vec::with_capacity(updates.len().saturating_add(removals.len()));
    for (idx, old_shape, new_shape) in updates {
        let Some(slot) = next_shapes.get_mut(idx) else {
            return Err(EngineError::IndexOutOfBounds {
                index: idx,
                len: next_shapes.len(),
            });
        };
        *slot = new_shape.clone();
        transitions.push(TimedShapeTransition::Updated {
            old_shape: Box::new(old_shape),
            new_shape: Box::new(new_shape),
        });
    }
    for (idx, removed_shape) in removals.into_iter().rev() {
        if idx >= next_shapes.len() {
            return Err(EngineError::IndexOutOfBounds {
                index: idx,
                len: next_shapes.len(),
            });
        }
        let _ = next_shapes.remove(idx);
        transitions.push(TimedShapeTransition::Removed {
            index: idx,
            shape_layer: Box::new(removed_shape),
        });
    }

    Ok((next_shapes, transitions))
}

pub(crate) fn apply_ripple_delete(
    project: &mut Project,
    composition_id: String,
    target: RippleDeleteTarget,
) -> Result<(DiffOp, DiffOp), EngineError> {
    let media_snapshot = project.media.clone();
    let transcripts_snapshot = project.transcripts.clone();
    let audio_tracks_snapshot = project.audio_tracks(&composition_id).to_vec();
    let timed_shapes_snapshot = project.timed_shapes(&composition_id).to_vec();

    let (removed_range, track_transitions, audio_track_transitions, timed_shape_transitions) =
        match target {
            RippleDeleteTarget::Clip { track_id, clip_id } => {
                let timeline = find_timeline_mut(project, &composition_id)?;
                let track_idx = find_track_index(timeline, &track_id)?;
                let track =
                    timeline
                        .tracks
                        .get_mut(track_idx)
                        .ok_or_else(|| EngineError::NotFound {
                            kind: "track",
                            id: track_id.clone(),
                        })?;
                let clip_idx = find_clip_index(track, &clip_id)?;
                let (removed_range, removed_dur) = {
                    let clip =
                        track
                            .clips
                            .get(clip_idx)
                            .ok_or_else(|| EngineError::NotFound {
                                kind: "clip",
                                id: clip_id.clone(),
                            })?;
                    (clip.timeline_range()?, clip.duration)
                };

                let old_clips = track.clips.clone();
                let mut new_clips = Vec::with_capacity(old_clips.len().saturating_sub(1));
                for (idx, clip) in old_clips.iter().enumerate() {
                    if idx == clip_idx {
                        continue;
                    }
                    let mut next_clip = clip.clone();
                    if next_clip.timeline_in >= removed_range.end {
                        let shifted = next_clip
                            .timeline_in
                            .checked_sub(removed_dur)
                            .map_err(DocError::Time)?;
                        if shifted < Ticks::ZERO {
                            return Err(EngineError::InvalidTimelineEdit {
                                reason: "ripple delete shift produced negative timeline_in",
                            });
                        }
                        next_clip.timeline_in = shifted;
                    }
                    new_clips.push(next_clip);
                }
                track.clips = new_clips.clone();

                (
                    removed_range,
                    vec![TrackClipsTransition {
                        track_id,
                        old_clips,
                        new_clips,
                    }],
                    Vec::new(),
                    Vec::new(),
                )
            }
            RippleDeleteTarget::Range { track_id, range } => {
                let removed_dur = range.duration().map_err(DocError::Time)?;
                if range.start < Ticks::ZERO || removed_dur <= Ticks::ZERO {
                    return Err(EngineError::InvalidTimelineEdit {
                        reason: "ripple delete range must be non-negative with strictly positive duration",
                    });
                }

                let (timeline_duration, target_indices, mut used_ids, timeline_tracks_snapshot) = {
                    let timeline = find_timeline_mut(project, &composition_id)?;
                    if range.end > timeline.duration {
                        return Err(EngineError::InvalidTimelineEdit {
                            reason: "ripple delete range exceeds timeline duration",
                        });
                    }
                    let target_indices: Vec<usize> = match &track_id {
                        Some(tid) => vec![find_track_index(timeline, tid)?],
                        None => (0..timeline.tracks.len()).collect(),
                    };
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
                    (
                        timeline.duration,
                        target_indices,
                        used_ids,
                        timeline.tracks.clone(),
                    )
                };

                let mut computed_tracks: Vec<(usize, TrackClipsTransition)> =
                    Vec::with_capacity(target_indices.len());
                for track_idx in target_indices {
                    let track = timeline_tracks_snapshot.get(track_idx).ok_or(
                        EngineError::InvalidTimelineEdit {
                            reason: "target track disappeared during ripple delete",
                        },
                    )?;
                    let old_clips = track.clips.clone();
                    let new_clips = compute_ripple_deleted_clips_for_range(
                        &old_clips,
                        track.kind,
                        range,
                        removed_dur,
                        &media_snapshot,
                        &transcripts_snapshot,
                        &mut used_ids,
                    )?;
                    computed_tracks.push((
                        track_idx,
                        TrackClipsTransition {
                            track_id: track.id.clone(),
                            old_clips,
                            new_clips,
                        },
                    ));
                }

                let mut computed_audio_tracks: Vec<(usize, AudioTrackClipsTransition)> = Vec::new();
                let mut computed_timed_shapes: Option<(
                    Vec<TimedShapeLayer>,
                    Vec<TimedShapeTransition>,
                )> = None;
                if track_id.is_none() {
                    computed_audio_tracks.reserve(audio_tracks_snapshot.len());
                    for (audio_idx, audio_track) in audio_tracks_snapshot.iter().enumerate() {
                        let old_clips = audio_track.clips.clone();
                        let new_clips = compute_ripple_deleted_audio_clips_for_range(
                            &old_clips,
                            range,
                            removed_dur,
                            &media_snapshot,
                            &mut used_ids,
                        )?;
                        computed_audio_tracks.push((
                            audio_idx,
                            AudioTrackClipsTransition {
                                track_id: audio_track.id.clone(),
                                old_clips,
                                new_clips,
                            },
                        ));
                    }

                    let (next_shapes, shape_transitions) = compute_ripple_timed_shape_transitions(
                        &timed_shapes_snapshot,
                        &[range],
                    )?;
                    for shape in &next_shapes {
                        let _ = shape.validate(timeline_duration, &project.variables)?;
                    }
                    if !shape_transitions.is_empty() {
                        computed_timed_shapes = Some((next_shapes, shape_transitions));
                    }
                }

                // Apply all computed transitions only after every track and timed shape succeeded validation.
                let mut transitions = Vec::with_capacity(computed_tracks.len());
                {
                    let timeline = find_timeline_mut(project, &composition_id)?;
                    for (track_idx, transition) in computed_tracks {
                        let track = timeline.tracks.get_mut(track_idx).ok_or(
                            EngineError::InvalidTimelineEdit {
                                reason: "target track disappeared during ripple delete",
                            },
                        )?;
                        track.clips = transition.new_clips.clone();
                        transitions.push(transition);
                    }
                }

                let mut audio_transitions = Vec::with_capacity(computed_audio_tracks.len());
                if !computed_audio_tracks.is_empty() {
                    let audio_tracks = project.audio_tracks.get_mut(&composition_id).ok_or(
                        EngineError::InvalidTimelineEdit {
                            reason: "composition audio tracks disappeared during ripple delete",
                        },
                    )?;
                    for (audio_idx, transition) in computed_audio_tracks {
                        let audio_track = audio_tracks.get_mut(audio_idx).ok_or(
                            EngineError::InvalidTimelineEdit {
                                reason: "target audio track disappeared during ripple delete",
                            },
                        )?;
                        audio_track.clips = transition.new_clips.clone();
                        audio_transitions.push(transition);
                    }
                }

                let shape_transitions = match computed_timed_shapes {
                    Some((next_shapes, shape_transitions)) => {
                        if next_shapes.is_empty() {
                            let _ = project.timed_shapes.remove(&composition_id);
                        } else {
                            project
                                .timed_shapes
                                .insert(composition_id.clone(), next_shapes);
                        }
                        shape_transitions
                    }
                    None => Vec::new(),
                };

                (range, transitions, audio_transitions, shape_transitions)
            }
        };

    let inverse_transitions = track_transitions
        .iter()
        .map(|t| TrackClipsTransition {
            track_id: t.track_id.clone(),
            old_clips: t.new_clips.clone(),
            new_clips: t.old_clips.clone(),
        })
        .collect();
    let inverse_audio_transitions = audio_track_transitions
        .iter()
        .map(|t| AudioTrackClipsTransition {
            track_id: t.track_id.clone(),
            old_clips: t.new_clips.clone(),
            new_clips: t.old_clips.clone(),
        })
        .collect();
    let inverse_timed_shape_transitions = timed_shape_transitions
        .iter()
        .rev()
        .map(TimedShapeTransition::invert)
        .collect();

    Ok((
        DiffOp::TimelineRippleApplied {
            composition_id: composition_id.clone(),
            removed_range,
            track_transitions,
            audio_track_transitions,
            timed_shape_transitions,
        },
        DiffOp::TimelineRippleApplied {
            composition_id,
            removed_range,
            track_transitions: inverse_transitions,
            audio_track_transitions: inverse_audio_transitions,
            timed_shape_transitions: inverse_timed_shape_transitions,
        },
    ))
}

pub(crate) struct ClipTrimmedReplay<'a> {
    pub composition_id: &'a str,
    pub track_id: &'a str,
    pub clip_id: &'a str,
    pub old_timeline_in: Ticks,
    pub old_duration: Ticks,
    pub old_source_in: Ticks,
    pub new_timeline_in: Ticks,
    pub new_duration: Ticks,
    pub new_source_in: Ticks,
}

pub(crate) fn replay_clip_trimmed(
    project: &mut Project,
    params: &ClipTrimmedReplay<'_>,
) -> Result<(), EngineError> {
    let ClipTrimmedReplay {
        composition_id,
        track_id,
        clip_id,
        old_timeline_in,
        old_duration,
        old_source_in,
        new_timeline_in,
        new_duration,
        new_source_in,
    } = *params;
    let timeline =
        find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipTrimmed: timed composition not found",
        })?;
    let track_idx =
        find_track_index(timeline, track_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipTrimmed: track not found",
        })?;
    let track = timeline
        .tracks
        .get_mut(track_idx)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipTrimmed: track not found",
        })?;
    let clip_idx = find_clip_index(track, clip_id).map_err(|_| EngineError::CorruptHistory {
        reason: "cannot replay ClipTrimmed: clip not found",
    })?;
    let clip = track
        .clips
        .get_mut(clip_idx)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipTrimmed: clip not found",
        })?;
    if clip.timeline_in != old_timeline_in
        || clip.duration != old_duration
        || clip.source_in != old_source_in
    {
        return Err(EngineError::CorruptHistory {
            reason: "clip timing diverged from undo history",
        });
    }
    clip.timeline_in = new_timeline_in;
    clip.duration = new_duration;
    clip.source_in = new_source_in;
    Ok(())
}

pub(crate) struct ClipSplitReplay<'a> {
    pub composition_id: &'a str,
    pub track_id: &'a str,
    pub clip_id: &'a str,
    pub clip_index: usize,
    pub old_duration: Ticks,
    pub left_duration: Ticks,
    pub right_clip: &'a Clip,
}

pub(crate) fn replay_clip_split(
    project: &mut Project,
    params: &ClipSplitReplay<'_>,
) -> Result<(), EngineError> {
    let ClipSplitReplay {
        composition_id,
        track_id,
        clip_id,
        clip_index,
        old_duration,
        left_duration,
        right_clip,
    } = *params;
    let timeline =
        find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipSplit: timed composition not found",
        })?;
    let track_idx =
        find_track_index(timeline, track_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipSplit: track not found",
        })?;
    let track = timeline
        .tracks
        .get_mut(track_idx)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipSplit: track not found",
        })?;
    let clip = track
        .clips
        .get_mut(clip_index)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipSplit: clip index out of bounds",
        })?;
    if clip.id != clip_id || clip.duration != old_duration {
        return Err(EngineError::CorruptHistory {
            reason: "clip state diverged from undo history during ClipSplit replay",
        });
    }
    clip.duration = left_duration;
    track
        .clips
        .insert(clip_index.saturating_add(1), right_clip.clone());
    Ok(())
}

pub(crate) struct ClipSplitRevertedReplay<'a> {
    pub composition_id: &'a str,
    pub track_id: &'a str,
    pub clip_id: &'a str,
    pub clip_index: usize,
    pub left_duration: Ticks,
    pub restored_duration: Ticks,
    pub right_clip_id: &'a str,
}

pub(crate) fn replay_clip_split_reverted(
    project: &mut Project,
    params: &ClipSplitRevertedReplay<'_>,
) -> Result<(), EngineError> {
    let ClipSplitRevertedReplay {
        composition_id,
        track_id,
        clip_id,
        clip_index,
        left_duration,
        restored_duration,
        right_clip_id,
    } = *params;
    let timeline =
        find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipSplitReverted: timed composition not found",
        })?;
    let track_idx =
        find_track_index(timeline, track_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipSplitReverted: track not found",
        })?;
    let track = timeline
        .tracks
        .get_mut(track_idx)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipSplitReverted: track not found",
        })?;
    let right_index = clip_index.saturating_add(1);
    let left_matches = track
        .clips
        .get(clip_index)
        .is_some_and(|c| c.id == clip_id && c.duration == left_duration);
    let right_matches = track
        .clips
        .get(right_index)
        .is_some_and(|c| c.id == right_clip_id);
    if !left_matches || !right_matches {
        return Err(EngineError::CorruptHistory {
            reason: "split clip pair diverged from undo history",
        });
    }
    let _ = track.clips.remove(right_index);
    if let Some(left) = track.clips.get_mut(clip_index) {
        left.duration = restored_duration;
    }
    Ok(())
}

pub(crate) struct ClipMovedReplay<'a> {
    pub composition_id: &'a str,
    pub from_track_id: &'a str,
    pub from_index: usize,
    pub to_track_id: &'a str,
    pub to_index: usize,
    pub clip_id: &'a str,
    pub old_timeline_in: Ticks,
    pub new_timeline_in: Ticks,
}

pub(crate) fn replay_clip_moved(
    project: &mut Project,
    params: &ClipMovedReplay<'_>,
) -> Result<(), EngineError> {
    let ClipMovedReplay {
        composition_id,
        from_track_id,
        from_index,
        to_track_id,
        to_index,
        clip_id,
        old_timeline_in,
        new_timeline_in,
    } = *params;
    let timeline =
        find_timeline_mut(project, composition_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipMoved: timed composition not found",
        })?;
    let from_track_idx =
        find_track_index(timeline, from_track_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipMoved: source track not found",
        })?;
    let to_track_idx =
        find_track_index(timeline, to_track_id).map_err(|_| EngineError::CorruptHistory {
            reason: "cannot replay ClipMoved: target track not found",
        })?;

    let target_len_after_remove = {
        let to_track = timeline
            .tracks
            .get(to_track_idx)
            .ok_or(EngineError::CorruptHistory {
                reason: "cannot replay ClipMoved: target track not found",
            })?;
        if from_track_idx == to_track_idx {
            to_track.clips.len().saturating_sub(1)
        } else {
            to_track.clips.len()
        }
    };
    if to_index > target_len_after_remove {
        return Err(EngineError::CorruptHistory {
            reason: "cannot replay ClipMoved: target clip index out of bounds",
        });
    }

    let mut clip = {
        let from_track =
            timeline
                .tracks
                .get_mut(from_track_idx)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipMoved: source track not found",
                })?;
        let existing = from_track
            .clips
            .get(from_index)
            .ok_or(EngineError::CorruptHistory {
                reason: "cannot replay ClipMoved: source clip index out of bounds",
            })?;
        if existing.id != clip_id || existing.timeline_in != old_timeline_in {
            return Err(EngineError::CorruptHistory {
                reason: "clip state diverged from undo history during ClipMoved replay",
            });
        }
        from_track.clips.remove(from_index)
    };

    clip.timeline_in = new_timeline_in;
    let to_track = timeline
        .tracks
        .get_mut(to_track_idx)
        .ok_or(EngineError::CorruptHistory {
            reason: "cannot replay ClipMoved: target track not found",
        })?;
    to_track.clips.insert(to_index, clip);
    Ok(())
}

pub(crate) fn replay_timeline_ripple_applied(
    project: &mut Project,
    composition_id: &str,
    track_transitions: &[TrackClipsTransition],
    audio_track_transitions: &[AudioTrackClipsTransition],
    timed_shape_transitions: &[TimedShapeTransition],
) -> Result<(), EngineError> {
    // Pre-validate all timeline, audio track, and timed shape targets before mutating any state.
    let mut track_indices = Vec::with_capacity(track_transitions.len());
    let timeline_duration = {
        let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
            EngineError::CorruptHistory {
                reason: "cannot replay TimelineRippleApplied: timed composition not found",
            }
        })?;
        for transition in track_transitions {
            let track_idx = find_track_index(timeline, &transition.track_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TimelineRippleApplied: track not found",
                }
            })?;
            let track = timeline
                .tracks
                .get(track_idx)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TimelineRippleApplied: track not found",
                })?;
            if track.clips != transition.old_clips {
                return Err(EngineError::CorruptHistory {
                    reason: "track clips diverged from undo history during ripple replay",
                });
            }
            track_indices.push(track_idx);
        }
        timeline.duration
    };

    let mut audio_track_indices = Vec::with_capacity(audio_track_transitions.len());
    if !audio_track_transitions.is_empty() {
        let audio_tracks = project.audio_tracks.get(composition_id).ok_or(
            EngineError::CorruptHistory {
                reason: "cannot replay TimelineRippleApplied: composition audio tracks not found",
            },
        )?;
        for transition in audio_track_transitions {
            let audio_idx = audio_tracks
                .iter()
                .position(|t| t.id == transition.track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TimelineRippleApplied: audio track not found",
                })?;
            let audio_track = audio_tracks
                .get(audio_idx)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TimelineRippleApplied: audio track not found",
                })?;
            if audio_track.clips != transition.old_clips {
                return Err(EngineError::CorruptHistory {
                    reason: "audio track clips diverged from undo history during ripple replay",
                });
            }
            audio_track_indices.push(audio_idx);
        }
    }

    let staged_timed_shapes = if timed_shape_transitions.is_empty() {
        None
    } else {
        let next_shapes = apply_timed_shape_transitions(
            project.timed_shapes(composition_id),
            timed_shape_transitions,
            false,
        )
        .map_err(|_| EngineError::CorruptHistory {
            reason: "timed shapes diverged from undo history during ripple replay",
        })?;
        for shape in &next_shapes {
            let _ = shape.validate(timeline_duration, &project.variables)?;
        }
        Some(next_shapes)
    };

    {
        let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
            EngineError::CorruptHistory {
                reason: "cannot replay TimelineRippleApplied: timed composition not found",
            }
        })?;
        for (track_idx, transition) in track_indices.into_iter().zip(track_transitions.iter()) {
            let track = timeline
                .tracks
                .get_mut(track_idx)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TimelineRippleApplied: track not found",
                })?;
            track.clips = transition.new_clips.clone();
        }
    }

    if !audio_track_transitions.is_empty() {
        let audio_tracks = project.audio_tracks.get_mut(composition_id).ok_or(
            EngineError::CorruptHistory {
                reason: "cannot replay TimelineRippleApplied: composition audio tracks not found",
            },
        )?;
        for (audio_idx, transition) in audio_track_indices
            .into_iter()
            .zip(audio_track_transitions.iter())
        {
            let audio_track =
                audio_tracks
                    .get_mut(audio_idx)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay TimelineRippleApplied: audio track not found",
                    })?;
            audio_track.clips = transition.new_clips.clone();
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

    Ok(())
}
