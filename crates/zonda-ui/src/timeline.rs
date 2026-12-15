use std::collections::BTreeSet;

use zonda_doc::{AudioClip, AudioTrack, Clip, CompositionKind, Project, Timeline, Track, TrackKind};
use zonda_proto::{Command, RippleDeleteTarget, Transaction};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};

/// Default number of timeline frames nudged by a single Move or fallback Trim step.
pub const DEFAULT_EDIT_STEP_FRAMES: i64 = 3;

/// Identifies a specific selected clip on a timed Composition's Timeline.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SelectedTimelineClip {
    pub track_id: String,
    pub clip_id: String,
    pub is_audio: bool,
}

/// Canonical display category for the four multi-track Timeline lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimelineLaneKind {
    Video,
    Overlay,
    Audio,
    Captions,
}

impl TimelineLaneKind {
    /// Canonical top-to-bottom lane order in Zonda's multi-track Timeline.
    pub const ALL: [Self; 4] = [Self::Video, Self::Overlay, Self::Audio, Self::Captions];

    /// Fluent `.ftl` key for this lane category's display title.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Video => "timeline-track-video",
            Self::Overlay => "timeline-track-overlay",
            Self::Audio => "timeline-track-audio",
            Self::Captions => "timeline-track-captions",
        }
    }

    /// Stable element key suffix for this lane category.
    pub const fn key_slug(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Overlay => "overlay",
            Self::Audio => "audio",
            Self::Captions => "captions",
        }
    }
}

/// Read-only view model of a single rendered clip on a Timeline lane.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineClipView {
    pub track_id: String,
    pub clip_id: String,
    pub name: String,
    pub media_id: String,
    pub lane_kind: TimelineLaneKind,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    pub start_frac: f32,
    pub width_frac: f32,
    pub is_audio: bool,
}

/// Read-only view model of one horizontal lane in the multi-track Timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineLaneView {
    pub lane_kind: TimelineLaneKind,
    /// Concrete `Track.id` or `AudioTrack.id`, or `None` for an empty placeholder lane.
    pub track_id: Option<String>,
    /// Display name override from the track, or `None` to fall back to `lane_kind.label_key()`.
    pub track_name: Option<String>,
    pub visible_or_unmuted: bool,
    pub clips: Vec<TimelineClipView>,
}

/// Read-only snapshot of an active timed Composition's multi-track Timeline layout.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineSnapshot {
    pub composition_id: String,
    pub duration: Ticks,
    pub frame_rate: FrameRate,
    pub lanes: Vec<TimelineLaneView>,
}

/// Availability of the four canonical timeline edit actions for the current selection & playhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineEditAvailability {
    pub can_split: bool,
    pub can_trim_in: bool,
    pub can_trim_out: bool,
    pub can_move_left: bool,
    pub can_move_right: bool,
    pub can_ripple_delete: bool,
}

/// Resolves the [`Timeline`] for `composition_id` if it is a timed Composition.
pub fn get_timed_timeline<'a>(project: &'a Project, composition_id: &str) -> Option<&'a Timeline> {
    let comp = project.compositions.get(composition_id)?;
    match &comp.body {
        CompositionKind::Timed { timeline } => Some(timeline),
        CompositionKind::Static { pages: _ } => None,
    }
}

/// Converts a normalized `[0.0, 1.0]` scrub position into exact `zonda-time` [`Ticks`] clamped to
/// `[0, duration]`, never producing NaN, infinity, or out-of-range ticks.
pub fn normalized_to_ticks(fraction: f32, duration: Ticks) -> Ticks {
    let dur = duration.as_i64();
    if dur <= 0 || !fraction.is_finite() {
        return Ticks::ZERO;
    }
    let clamped = f64::from(fraction).clamp(0.0, 1.0);
    let raw = (clamped * (dur as f64)).round();
    Ticks::new((raw as i64).clamp(0, dur))
}

/// Converts an exact [`Ticks`] offset into a normalized `[0.0, 1.0]` fraction of `duration`.
pub fn ticks_to_normalized(ticks: Ticks, duration: Ticks) -> f32 {
    let dur = duration.as_i64();
    if dur <= 0 {
        return 0.0;
    }
    let clamped = ticks.as_i64().clamp(0, dur);
    ((clamped as f64) / (dur as f64)).clamp(0.0, 1.0) as f32
}

/// Builds an ordered multi-track [`TimelineSnapshot`] covering all four canonical lane types
/// (`Video`, `Overlay`, `Audio`, `Captions`) for a timed Composition.
///
/// Every present track of each kind is emitted in order; any category with zero tracks receives
/// a clean empty placeholder lane so all four track types remain visible and addressable.
pub fn build_timeline_snapshot(project: &Project, composition_id: &str) -> Option<TimelineSnapshot> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let audio_tracks = project.audio_tracks(composition_id);
    let dur = timeline.duration;

    let mut lanes = Vec::new();

    for lane_kind in TimelineLaneKind::ALL {
        match lane_kind {
            TimelineLaneKind::Video | TimelineLaneKind::Overlay | TimelineLaneKind::Captions => {
                let target_kind = match lane_kind {
                    TimelineLaneKind::Video => TrackKind::Video,
                    TimelineLaneKind::Overlay => TrackKind::Overlay,
                    TimelineLaneKind::Captions => TrackKind::Caption,
                    TimelineLaneKind::Audio => continue,
                };
                let matching: Vec<&Track> = timeline
                    .tracks
                    .iter()
                    .filter(|t| t.kind == target_kind)
                    .collect();

                if matching.is_empty() {
                    lanes.push(TimelineLaneView {
                        lane_kind,
                        track_id: None,
                        track_name: None,
                        visible_or_unmuted: true,
                        clips: Vec::new(),
                    });
                } else {
                    for track in matching {
                        let clips = track
                            .clips
                            .iter()
                            .map(|clip| clip_to_view(track, clip, lane_kind, dur))
                            .collect();
                        lanes.push(TimelineLaneView {
                            lane_kind,
                            track_id: Some(track.id.clone()),
                            track_name: Some(track.name.clone()),
                            visible_or_unmuted: track.visible,
                            clips,
                        });
                    }
                }
            }
            TimelineLaneKind::Audio => {
                if audio_tracks.is_empty() {
                    lanes.push(TimelineLaneView {
                        lane_kind: TimelineLaneKind::Audio,
                        track_id: None,
                        track_name: None,
                        visible_or_unmuted: true,
                        clips: Vec::new(),
                    });
                } else {
                    for audio_track in audio_tracks {
                        let clips = audio_track
                            .clips
                            .iter()
                            .map(|clip| audio_clip_to_view(audio_track, clip, dur))
                            .collect();
                        lanes.push(TimelineLaneView {
                            lane_kind: TimelineLaneKind::Audio,
                            track_id: Some(audio_track.id.clone()),
                            track_name: Some(audio_track.name.clone()),
                            visible_or_unmuted: !audio_track.muted,
                            clips,
                        });
                    }
                }
            }
        }
    }

    Some(TimelineSnapshot {
        composition_id: composition_id.to_string(),
        duration: dur,
        frame_rate: timeline.frame_rate,
        lanes,
    })
}

fn clip_to_view(
    track: &Track,
    clip: &Clip,
    lane_kind: TimelineLaneKind,
    timeline_duration: Ticks,
) -> TimelineClipView {
    let start_frac = ticks_to_normalized(clip.timeline_in, timeline_duration);
    let end_ticks = Ticks::new(
        clip.timeline_in
            .as_i64()
            .saturating_add(clip.duration.as_i64()),
    );
    let end_frac = ticks_to_normalized(end_ticks, timeline_duration);
    let width_frac = (end_frac - start_frac).clamp(0.0, 1.0 - start_frac);
    TimelineClipView {
        track_id: track.id.clone(),
        clip_id: clip.id.clone(),
        name: clip.name.clone(),
        media_id: clip.media_id.clone(),
        lane_kind,
        timeline_in: clip.timeline_in,
        duration: clip.duration,
        source_in: clip.source_in,
        playback_rate: clip.playback_rate,
        start_frac,
        width_frac,
        is_audio: false,
    }
}

fn audio_clip_to_view(
    track: &AudioTrack,
    clip: &AudioClip,
    timeline_duration: Ticks,
) -> TimelineClipView {
    let start_frac = ticks_to_normalized(clip.timeline_in, timeline_duration);
    let end_ticks = Ticks::new(
        clip.timeline_in
            .as_i64()
            .saturating_add(clip.duration.as_i64()),
    );
    let end_frac = ticks_to_normalized(end_ticks, timeline_duration);
    let width_frac = (end_frac - start_frac).clamp(0.0, 1.0 - start_frac);
    TimelineClipView {
        track_id: track.id.clone(),
        clip_id: clip.id.clone(),
        name: clip.name.clone(),
        media_id: clip.media_id.clone(),
        lane_kind: TimelineLaneKind::Audio,
        timeline_in: clip.timeline_in,
        duration: clip.duration,
        source_in: clip.source_in,
        playback_rate: clip.playback_rate,
        start_frac,
        width_frac,
        is_audio: true,
    }
}

/// Resolves a valid selected clip for `composition_id`, preserving `current` when it still exists
/// and otherwise picking the first editable clip (preferring Video, then Overlay, Caption, Audio).
pub fn resolve_selected_clip(
    project: &Project,
    composition_id: &str,
    current: Option<&SelectedTimelineClip>,
) -> Option<SelectedTimelineClip> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let audio_tracks = project.audio_tracks(composition_id);

    if let Some(sel) = current {
        if sel.is_audio {
            if audio_tracks.iter().any(|t| {
                t.id == sel.track_id && t.clips.iter().any(|c| c.id == sel.clip_id)
            }) {
                return Some(sel.clone());
            }
        } else if timeline
            .tracks
            .iter()
            .any(|t| t.id == sel.track_id && t.clips.iter().any(|c| c.id == sel.clip_id))
        {
            return Some(sel.clone());
        }
    }

    for kind in [TrackKind::Video, TrackKind::Overlay, TrackKind::Caption] {
        for track in &timeline.tracks {
            if track.kind == kind
                && let Some(clip) = track.clips.first()
            {
                return Some(SelectedTimelineClip {
                    track_id: track.id.clone(),
                    clip_id: clip.id.clone(),
                    is_audio: false,
                });
            }
        }
    }

    for track in audio_tracks {
        if let Some(clip) = track.clips.first() {
            return Some(SelectedTimelineClip {
                track_id: track.id.clone(),
                clip_id: clip.id.clone(),
                is_audio: true,
            });
        }
    }

    None
}

/// Generates a deterministic, collision-free clip identifier across all timeline & audio tracks.
pub fn next_unique_clip_id(project: &Project, composition_id: &str, base_clip_id: &str) -> String {
    let mut used = BTreeSet::new();
    if let Some(timeline) = get_timed_timeline(project, composition_id) {
        for track in &timeline.tracks {
            for clip in &track.clips {
                used.insert(clip.id.as_str());
            }
        }
    }
    for audio_track in project.audio_tracks(composition_id) {
        for clip in &audio_track.clips {
            used.insert(clip.id.as_str());
        }
    }

    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base_clip_id}-part-{suffix}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

/// Computes the exact frame-aligned tick step for timeline edit controls (`step_frames` frames).
pub fn edit_step_ticks(frame_rate: FrameRate, step_frames: i64) -> Ticks {
    let frames = step_frames.max(1);
    frame_rate
        .frame_to_ticks(frames)
        .ok()
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_millis(100).unwrap_or(Ticks::new(1)))
}

fn find_track_and_clip<'a>(
    timeline: &'a Timeline,
    track_id: &str,
    clip_id: &str,
) -> Option<(&'a Track, &'a Clip)> {
    let track = timeline.tracks.iter().find(|t| t.id == track_id)?;
    let clip = track.clips.iter().find(|c| c.id == clip_id)?;
    Some((track, clip))
}

fn has_track_overlap(track: &Track, exclude_clip_id: &str, candidate: TimeRange) -> bool {
    for other in &track.clips {
        if other.id == exclude_clip_id {
            continue;
        }
        if let Ok(other_range) = other.timeline_range()
            && other_range.intersects(candidate)
        {
            return true;
        }
    }
    false
}

fn exact_scaled_ticks(delta: Ticks, rate: Rational) -> Option<Ticks> {
    if delta < Ticks::ZERO || !rate.is_positive() {
        return None;
    }
    let scaled = i128::from(delta.as_i64())
        .checked_mul(i128::from(rate.num()))?
        / i128::from(rate.den());
    i64::try_from(scaled).ok().map(Ticks::new)
}

fn source_bounds_fit(
    project: &Project,
    track_kind: TrackKind,
    clip: &Clip,
    new_duration: Ticks,
    new_source_in: Ticks,
) -> bool {
    if new_duration <= Ticks::ZERO || new_source_in < Ticks::ZERO {
        return false;
    }
    let Some(scaled) = exact_scaled_ticks(new_duration, clip.playback_rate) else {
        return false;
    };
    if scaled <= Ticks::ZERO {
        return false;
    }
    let Some(source_out) = new_source_in.checked_add(scaled).ok() else {
        return false;
    };

    if track_kind == TrackKind::Video {
        let Some(media) = project.media.get(&clip.media_id) else {
            return false;
        };
        let Some(media_dur) = media.duration else {
            return false;
        };
        if source_out > media_dur {
            return false;
        }
        let den = i128::from(clip.playback_rate.den());
        let Some(lhs) = i128::from(new_source_in.as_i64())
            .checked_mul(den)
            .and_then(|s| {
                i128::from(new_duration.as_i64())
                    .checked_mul(i128::from(clip.playback_rate.num()))
                    .and_then(|d| s.checked_add(d))
            })
        else {
            return false;
        };
        let Some(rhs) = i128::from(media_dur.as_i64()).checked_mul(den) else {
            return false;
        };
        if lhs > rhs {
            return false;
        }
    }
    true
}

/// Builds an atomic `Command::SplitClip` [`Transaction`] splitting `(track_id, clip_id)` at exact
/// `split_at` ticks, returning the deterministic `new_clip_id` alongside the validated Transaction.
pub fn build_split_clip_transaction(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    split_at: Ticks,
    tx_label: String,
) -> Option<(String, Transaction)> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (track, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let range = clip.timeline_range().ok()?;
    if split_at <= range.start || split_at >= range.end {
        return None;
    }

    let left_dur = split_at.checked_sub(range.start).ok()?;
    let right_dur = range.end.checked_sub(split_at).ok()?;
    let source_advance = exact_scaled_ticks(left_dur, clip.playback_rate)?;
    if source_advance <= Ticks::ZERO {
        return None;
    }
    let right_source_in = clip.source_in.checked_add(source_advance).ok()?;
    if !source_bounds_fit(project, track.kind, clip, left_dur, clip.source_in)
        || !source_bounds_fit(project, track.kind, clip, right_dur, right_source_in)
    {
        return None;
    }

    let new_clip_id = next_unique_clip_id(project, composition_id, clip_id);
    let tx = Transaction::single(
        tx_label,
        Command::SplitClip {
            composition_id: composition_id.to_string(),
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            split_at,
            new_clip_id: new_clip_id.clone(),
            new_clip_name: None,
        },
    )
    .ok()?;
    Some((new_clip_id, tx))
}

/// Builds an atomic `Command::TrimClip` [`Transaction`] trimming the clip's in-point to exact
/// `new_timeline_in` ticks while keeping the out-point anchored and advancing `source_in` by the
/// exact rational delta.
pub fn build_trim_clip_in_transaction(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    new_timeline_in: Ticks,
    tx_label: String,
) -> Option<Transaction> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (track, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let range = clip.timeline_range().ok()?;

    if new_timeline_in < Ticks::ZERO
        || new_timeline_in >= range.end
        || new_timeline_in == range.start
    {
        return None;
    }
    let new_duration = range.end.checked_sub(new_timeline_in).ok()?;
    let new_source_in = if new_timeline_in > range.start {
        let delta = new_timeline_in.checked_sub(range.start).ok()?;
        let src_delta = exact_scaled_ticks(delta, clip.playback_rate)?;
        clip.source_in.checked_add(src_delta).ok()?
    } else {
        let delta = range.start.checked_sub(new_timeline_in).ok()?;
        let src_delta = exact_scaled_ticks(delta, clip.playback_rate)?;
        clip.source_in.checked_sub(src_delta).ok()?
    };

    if new_source_in < Ticks::ZERO {
        return None;
    }
    let new_range = TimeRange::from_start_duration(new_timeline_in, new_duration).ok()?;
    if new_range.end > timeline.duration || has_track_overlap(track, clip_id, new_range) {
        return None;
    }
    if !source_bounds_fit(project, track.kind, clip, new_duration, new_source_in) {
        return None;
    }

    Transaction::single(
        tx_label,
        Command::TrimClip {
            composition_id: composition_id.to_string(),
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            timeline_in: new_timeline_in,
            duration: new_duration,
            source_in: new_source_in,
        },
    )
    .ok()
}

/// Builds an atomic `Command::TrimClip` [`Transaction`] trimming the clip's out-point to exact
/// `new_duration` ticks while keeping `timeline_in` and `source_in` anchored.
pub fn build_trim_clip_out_transaction(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    new_duration: Ticks,
    tx_label: String,
) -> Option<Transaction> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (track, clip) = find_track_and_clip(timeline, track_id, clip_id)?;

    if new_duration <= Ticks::ZERO || new_duration == clip.duration {
        return None;
    }
    let new_range = TimeRange::from_start_duration(clip.timeline_in, new_duration).ok()?;
    if new_range.end > timeline.duration || has_track_overlap(track, clip_id, new_range) {
        return None;
    }
    if !source_bounds_fit(project, track.kind, clip, new_duration, clip.source_in) {
        return None;
    }

    Transaction::single(
        tx_label,
        Command::TrimClip {
            composition_id: composition_id.to_string(),
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            timeline_in: clip.timeline_in,
            duration: new_duration,
            source_in: clip.source_in,
        },
    )
    .ok()
}

/// Computes the target `new_timeline_in` for a UI Trim-In action: prefers trimming to `playhead`
/// when `playhead` lies strictly inside the clip; otherwise advances `timeline_in` by `step_ticks`.
pub fn resolve_trim_in_target(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    playhead: Ticks,
) -> Option<Ticks> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (_, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let range = clip.timeline_range().ok()?;
    if playhead > range.start && playhead < range.end {
        return Some(playhead);
    }
    let step = edit_step_ticks(timeline.frame_rate, DEFAULT_EDIT_STEP_FRAMES);
    let candidate = range.start.checked_add(step).ok()?;
    if candidate < range.end {
        Some(candidate)
    } else {
        let one_frame = edit_step_ticks(timeline.frame_rate, 1);
        let fallback = range.start.checked_add(one_frame).ok()?;
        (fallback < range.end).then_some(fallback)
    }
}

/// Computes the target `new_duration` for a UI Trim-Out action: prefers trimming out to `playhead`
/// when `playhead` lies strictly inside the clip; otherwise shortens `duration` by `step_ticks`.
pub fn resolve_trim_out_target(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    playhead: Ticks,
) -> Option<Ticks> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (_, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let range = clip.timeline_range().ok()?;
    if playhead > range.start && playhead < range.end {
        return playhead.checked_sub(range.start).ok();
    }
    let step = edit_step_ticks(timeline.frame_rate, DEFAULT_EDIT_STEP_FRAMES);
    if clip.duration > step {
        clip.duration.checked_sub(step).ok()
    } else {
        let one_frame = edit_step_ticks(timeline.frame_rate, 1);
        if clip.duration > one_frame {
            clip.duration.checked_sub(one_frame).ok()
        } else {
            None
        }
    }
}

/// Builds an atomic `Command::MoveClip` [`Transaction`] moving `(track_id, clip_id)` to exact
/// `new_timeline_in` ticks (and optional compatible `target_track_id`).
pub fn build_move_clip_transaction(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    target_track_id: Option<&str>,
    new_timeline_in: Ticks,
    tx_label: String,
) -> Option<Transaction> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let (source_track, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let dest_track_id = target_track_id.unwrap_or(track_id);
    let dest_track = timeline.tracks.iter().find(|t| t.id == dest_track_id)?;

    if source_track.kind != dest_track.kind {
        return None;
    }
    if new_timeline_in < Ticks::ZERO {
        return None;
    }
    if dest_track_id == track_id && new_timeline_in == clip.timeline_in {
        return None;
    }
    let new_range = TimeRange::from_start_duration(new_timeline_in, clip.duration).ok()?;
    if new_range.end > timeline.duration || has_track_overlap(dest_track, clip_id, new_range) {
        return None;
    }

    Transaction::single(
        tx_label,
        Command::MoveClip {
            composition_id: composition_id.to_string(),
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            target_track_id: target_track_id
                .filter(|tid| *tid != track_id)
                .map(ToString::to_string),
            new_timeline_in,
        },
    )
    .ok()
}

/// Resolves a clamped, non-overlapping target `new_timeline_in` when nudging a clip left (`-1`)
/// or right (`+1`) by exact frame ticks.
pub fn resolve_nudge_move_target(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    direction: i64,
) -> Option<Ticks> {
    if direction == 0 {
        return None;
    }
    let timeline = get_timed_timeline(project, composition_id)?;
    let (track, clip) = find_track_and_clip(timeline, track_id, clip_id)?;
    let step = edit_step_ticks(timeline.frame_rate, DEFAULT_EDIT_STEP_FRAMES);

    let max_start = timeline.duration.checked_sub(clip.duration).ok()?;
    let raw_target = if direction > 0 {
        Ticks::new(
            clip.timeline_in
                .as_i64()
                .saturating_add(step.as_i64())
                .min(max_start.as_i64()),
        )
    } else {
        Ticks::new(
            clip.timeline_in
                .as_i64()
                .saturating_sub(step.as_i64())
                .max(0),
        )
    };

    if raw_target != clip.timeline_in
        && let Ok(range) = TimeRange::from_start_duration(raw_target, clip.duration)
        && range.end <= timeline.duration
        && !has_track_overlap(track, clip_id, range)
    {
        return Some(raw_target);
    }

    // Clamp cleanly right up against the nearest neighbor boundary if a full step would collide.
    if direction > 0 {
        let next_start = track
            .clips
            .iter()
            .filter(|other| other.id != clip_id && other.timeline_in >= clip.timeline_in)
            .map(|other| other.timeline_in)
            .min()
            .unwrap_or(timeline.duration);
        let flush_start = next_start.checked_sub(clip.duration).ok()?;
        if flush_start > clip.timeline_in
            && let Ok(range) = TimeRange::from_start_duration(flush_start, clip.duration)
            && !has_track_overlap(track, clip_id, range)
        {
            return Some(flush_start);
        }
    } else {
        let prev_end = track
            .clips
            .iter()
            .filter(|other| other.id != clip_id)
            .filter_map(|other| other.timeline_range().ok().map(|r| r.end))
            .filter(|end| *end <= clip.timeline_in)
            .max()
            .unwrap_or(Ticks::ZERO);
        if prev_end < clip.timeline_in
            && let Ok(range) = TimeRange::from_start_duration(prev_end, clip.duration)
            && !has_track_overlap(track, clip_id, range)
        {
            return Some(prev_end);
        }
    }

    None
}

/// Builds an atomic `Command::RippleDelete` [`Transaction`] removing `(track_id, clip_id)` and
/// shifting downstream clips left by the exact removed tick duration.
pub fn build_ripple_delete_clip_transaction(
    project: &Project,
    composition_id: &str,
    track_id: &str,
    clip_id: &str,
    tx_label: String,
) -> Option<Transaction> {
    let timeline = get_timed_timeline(project, composition_id)?;
    let _ = find_track_and_clip(timeline, track_id, clip_id)?;

    Transaction::single(
        tx_label,
        Command::RippleDelete {
            composition_id: composition_id.to_string(),
            target: RippleDeleteTarget::Clip {
                track_id: track_id.to_string(),
                clip_id: clip_id.to_string(),
            },
        },
    )
    .ok()
}

/// Computes which edit actions are currently valid for `selected` at `playhead`.
pub fn compute_edit_availability(
    project: &Project,
    composition_id: &str,
    selected: Option<&SelectedTimelineClip>,
    playhead: Ticks,
) -> TimelineEditAvailability {
    let Some(sel) = selected else {
        return TimelineEditAvailability::default();
    };
    if sel.is_audio {
        // Explicit AudioTrack clips do not currently support TrimClip/SplitClip/MoveClip commands;
        // ripple-delete by range is possible but clip-targeted edits target timeline tracks.
        return TimelineEditAvailability::default();
    }

    let can_split = build_split_clip_transaction(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        playhead,
        "split".to_string(),
    )
    .is_some();

    let can_trim_in = resolve_trim_in_target(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        playhead,
    )
    .and_then(|target| {
        build_trim_clip_in_transaction(
            project,
            composition_id,
            &sel.track_id,
            &sel.clip_id,
            target,
            "trim_in".to_string(),
        )
    })
    .is_some();

    let can_trim_out = resolve_trim_out_target(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        playhead,
    )
    .and_then(|dur| {
        build_trim_clip_out_transaction(
            project,
            composition_id,
            &sel.track_id,
            &sel.clip_id,
            dur,
            "trim_out".to_string(),
        )
    })
    .is_some();

    let can_move_left = resolve_nudge_move_target(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        -1,
    )
    .and_then(|target| {
        build_move_clip_transaction(
            project,
            composition_id,
            &sel.track_id,
            &sel.clip_id,
            None,
            target,
            "move_left".to_string(),
        )
    })
    .is_some();

    let can_move_right = resolve_nudge_move_target(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        1,
    )
    .and_then(|target| {
        build_move_clip_transaction(
            project,
            composition_id,
            &sel.track_id,
            &sel.clip_id,
            None,
            target,
            "move_right".to_string(),
        )
    })
    .is_some();

    let can_ripple_delete = build_ripple_delete_clip_transaction(
        project,
        composition_id,
        &sel.track_id,
        &sel.clip_id,
        "ripple_delete".to_string(),
    )
    .is_some();

    TimelineEditAvailability {
        can_split,
        can_trim_in,
        can_trim_out,
        can_move_left,
        can_move_right,
        can_ripple_delete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{
        ColorRgba, Composition, MediaKind, MediaStorage, SmartMedia, Transform2D,
    };

    fn sample_timed_project() -> Project {
        let mut proj = Project::new("Timeline Unit", "2026-12-15T00:00:00Z").expect("proj");
        let two_sec = Ticks::from_seconds(2).expect("2s");
        proj.media.insert(
            "m-vid".to_string(),
            SmartMedia {
                id: "m-vid".to_string(),
                kind: MediaKind::Video,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/v.mp4".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                width: 128,
                height: 96,
                duration: Some(two_sec),
            },
        );
        let one_sec = Ticks::from_seconds(1).expect("1s");
        proj.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Cut".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(16, 18, 22, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: two_sec,
                        tracks: vec![Track {
                            id: "track-v1".to_string(),
                            name: "Video 1".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "m-vid".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: one_sec,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        }],
                    },
                },
            },
        );
        proj
    }

    #[test]
    fn normalized_to_ticks_clamps_and_rejects_non_finite() {
        let one_sec = Ticks::from_seconds(1).expect("1s");
        assert_eq!(normalized_to_ticks(0.0, one_sec), Ticks::ZERO);
        assert_eq!(normalized_to_ticks(1.0, one_sec), one_sec);
        assert_eq!(
            normalized_to_ticks(0.5, one_sec),
            Ticks::from_millis(500).expect("500ms")
        );
        assert_eq!(normalized_to_ticks(f32::NAN, one_sec), Ticks::ZERO);
        assert_eq!(normalized_to_ticks(f32::INFINITY, one_sec), Ticks::ZERO);
        assert_eq!(normalized_to_ticks(-0.5, one_sec), Ticks::ZERO);
        assert_eq!(normalized_to_ticks(2.0, one_sec), one_sec);
    }

    #[test]
    fn snapshot_always_includes_all_four_canonical_lane_kinds() {
        let proj = sample_timed_project();
        let snap = build_timeline_snapshot(&proj, "comp-1").expect("snapshot");
        assert_eq!(snap.lanes.len(), 4);
        assert_eq!(snap.lanes[0].lane_kind, TimelineLaneKind::Video);
        assert_eq!(snap.lanes[0].clips.len(), 1);
        assert_eq!(snap.lanes[1].lane_kind, TimelineLaneKind::Overlay);
        assert!(snap.lanes[1].clips.is_empty());
        assert_eq!(snap.lanes[2].lane_kind, TimelineLaneKind::Audio);
        assert!(snap.lanes[2].clips.is_empty());
        assert_eq!(snap.lanes[3].lane_kind, TimelineLaneKind::Captions);
        assert!(snap.lanes[3].clips.is_empty());
    }

    #[test]
    fn edit_builders_produce_exact_tick_transactions_and_guard_bounds() {
        let proj = sample_timed_project();
        let half_sec = Ticks::from_millis(500).expect("500ms");

        // Split at 0 fails, split at 500ms succeeds
        assert!(
            build_split_clip_transaction(
                &proj,
                "comp-1",
                "track-v1",
                "clip-1",
                Ticks::ZERO,
                "Split".to_string()
            )
            .is_none()
        );
        let (new_id, split_tx) = build_split_clip_transaction(
            &proj,
            "comp-1",
            "track-v1",
            "clip-1",
            half_sec,
            "Split".to_string(),
        )
        .expect("split tx");
        assert_eq!(new_id, "clip-1-part-2");
        assert!(split_tx.validate().is_ok());

        // Trim-In to 250ms advances source_in by exact 250ms
        let quarter_sec = Ticks::from_millis(250).expect("250ms");
        let trim_in_tx = build_trim_clip_in_transaction(
            &proj,
            "comp-1",
            "track-v1",
            "clip-1",
            quarter_sec,
            "Trim In".to_string(),
        )
        .expect("trim in tx");
        assert_eq!(
            trim_in_tx.commands[0],
            Command::TrimClip {
                composition_id: "comp-1".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-1".to_string(),
                timeline_in: quarter_sec,
                duration: Ticks::from_millis(750).expect("750ms"),
                source_in: quarter_sec,
            }
        );

        // Trim-Out to 750ms keeps timeline_in and source_in at 0
        let trim_out_tx = build_trim_clip_out_transaction(
            &proj,
            "comp-1",
            "track-v1",
            "clip-1",
            Ticks::from_millis(750).expect("750ms"),
            "Trim Out".to_string(),
        )
        .expect("trim out tx");
        assert_eq!(
            trim_out_tx.commands[0],
            Command::TrimClip {
                composition_id: "comp-1".to_string(),
                track_id: "track-v1".to_string(),
                clip_id: "clip-1".to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_millis(750).expect("750ms"),
                source_in: Ticks::ZERO,
            }
        );

        // Move right succeeds (room up to 2s), move left from 0 fails
        assert!(resolve_nudge_move_target(&proj, "comp-1", "track-v1", "clip-1", -1).is_none());
        let right_target =
            resolve_nudge_move_target(&proj, "comp-1", "track-v1", "clip-1", 1).expect("right");
        let move_tx = build_move_clip_transaction(
            &proj,
            "comp-1",
            "track-v1",
            "clip-1",
            None,
            right_target,
            "Move".to_string(),
        )
        .expect("move tx");
        assert!(move_tx.validate().is_ok());

        // Ripple delete succeeds
        let ripple_tx = build_ripple_delete_clip_transaction(
            &proj,
            "comp-1",
            "track-v1",
            "clip-1",
            "Ripple".to_string(),
        )
        .expect("ripple tx");
        assert!(ripple_tx.validate().is_ok());
    }
}
