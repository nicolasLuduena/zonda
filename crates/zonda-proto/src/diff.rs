use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CopyDoc, Deliverable, DocError, Layer,
    LayerProperty, MAX_AUDIO_CLIPS_PER_TRACK, MAX_AUDIO_TRACKS, MAX_STATIC_PAGES,
    MAX_TIMED_SHAPES_PER_COMPOSITION, MAX_TRANSCRIPT_WORDS, Page, Project, SmartMedia,
    TimedShapeLayer, Timeline, Track, TranscriptAsset, TranscriptWord, Transform2D, Variable,
    VariableId, VariableValue, validate_copy_doc_content, validate_copy_doc_path,
    validate_copy_doc_rel_path, validate_identifier, validate_label,
};
use zonda_time::{Ticks, TimeRange};

use crate::bounds::{DEFAULT_MAX_PROTO_JSON_DEPTH, ProtoParseLimits, decode_bounded_json};
use crate::command::{
    MAX_RESTORE_TRANSCRIPT_DOCS, MAX_TRANSCRIPT_CUT_SPANS, validate_audio_clip_static,
    validate_audio_track_static, validate_canvas_dimensions, validate_clip_bounds_static,
    validate_clip_static, validate_composition_static, validate_deliverable_static,
    validate_document_replaced_copy_docs, validate_ext_map_proto, validate_ext_namespace,
    validate_json_value_depth, validate_layer_static, validate_positive_nonnegative_range,
    validate_timeline_static, validate_variable_proto,
};
use crate::error::ProtoError;
use crate::transcript_delta::TranscriptDocDelta;

/// Recorded `(width, height)` dimensions for a single [`zonda_doc::Page`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageDimensions {
    pub page_id: String,
    pub width: u32,
    pub height: u32,
}

impl PageDimensions {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            page_id,
            width,
            height,
        } = self;
        validate_identifier(page_id, "diff.page_id")?;
        validate_canvas_dimensions(*width, *height, "diff.dimensions")?;
        Ok(())
    }
}

/// Snapshot of a [`zonda_doc::Composition`]'s spatial canvas dimensions for reversible resize diffs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompositionDimensions {
    Static { pages: Vec<PageDimensions> },
    Timed { width: u32, height: u32 },
}

impl CompositionDimensions {
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Static { pages } => {
                if pages.is_empty() || pages.len() > MAX_STATIC_PAGES {
                    return Err(ProtoError::InvalidField {
                        field: "diff.pages",
                        reason: "static composition dimensions must contain between 1 and MAX_STATIC_PAGES pages",
                    });
                }
                let mut seen = BTreeSet::new();
                for page in pages {
                    page.validate()?;
                    if !seen.insert(page.page_id.as_str()) {
                        return Err(ProtoError::InvalidField {
                            field: "diff.pages",
                            reason: "duplicate page_id in composition dimensions",
                        });
                    }
                }
                Ok(())
            }
            Self::Timed { width, height } => {
                validate_canvas_dimensions(*width, *height, "diff.dimensions")
            }
        }
    }
}

/// Before/after clip lists for a single [`zonda_doc::Track`] affected by a ripple timeline edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackClipsTransition {
    pub track_id: String,
    pub old_clips: Vec<Clip>,
    pub new_clips: Vec<Clip>,
}

impl TrackClipsTransition {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            track_id,
            old_clips,
            new_clips,
        } = self;
        validate_identifier(track_id, "diff.track_id")?;
        validate_clip_slice_non_overlapping(old_clips)?;
        validate_clip_slice_non_overlapping(new_clips)?;
        Ok(())
    }
}

fn validate_clip_slice_non_overlapping(clips: &[Clip]) -> Result<(), ProtoError> {
    let mut seen_ids = BTreeSet::new();
    let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
    for clip in clips {
        let range = validate_clip_static(clip)?;
        if !seen_ids.insert(clip.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "diff.clips",
                reason: "duplicate clip id within track transition",
            });
        }
        ranges.push(range);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    for pair in ranges.windows(2) {
        if let (Some(prev), Some(next)) = (pair.first(), pair.get(1))
            && prev.intersects(*next)
        {
            return Err(ProtoError::InvalidField {
                field: "diff.clips",
                reason: "clips within track transition must not overlap",
            });
        }
    }
    Ok(())
}

/// Before/after clip lists for a single [`zonda_doc::AudioTrack`] affected by a ripple timeline edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTrackClipsTransition {
    pub track_id: String,
    pub old_clips: Vec<AudioClip>,
    pub new_clips: Vec<AudioClip>,
}

/// Indexed [`Clip`] entry recorded inside a compact [`TrackClipsDelta`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedClip {
    pub index: usize,
    pub clip: Clip,
}

/// Compact reversible clip delta for a single [`zonda_doc::Track`] affected by a transcript cut.
///
/// Records only clips removed, trimmed, or split around the cut ranges; untouched surviving clips
/// are shifted deterministically using exact `zonda-time` ticks without duplicating unchanged tracks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackClipsDelta {
    pub track_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_clips: Vec<IndexedClip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inserted_clips: Vec<IndexedClip>,
}

impl TrackClipsDelta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            track_id,
            removed_clips,
            inserted_clips,
        } = self;
        validate_identifier(track_id, "diff.track_id")?;
        validate_indexed_clips(removed_clips, "diff.removed_clips")?;
        validate_indexed_clips(inserted_clips, "diff.inserted_clips")?;
        Ok(())
    }
}

fn validate_indexed_clips(entries: &[IndexedClip], field: &'static str) -> Result<(), ProtoError> {
    let mut prev_index: Option<usize> = None;
    let mut seen_ids = BTreeSet::new();
    for entry in entries {
        let _ = validate_clip_static(&entry.clip)?;
        if let Some(prev) = prev_index
            && entry.index <= prev
        {
            return Err(ProtoError::InvalidField {
                field,
                reason: "delta clip indices must be strictly ascending",
            });
        }
        if !seen_ids.insert(entry.clip.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field,
                reason: "duplicate clip id within track delta",
            });
        }
        prev_index = Some(entry.index);
    }
    Ok(())
}

/// Indexed [`AudioClip`] entry recorded inside a compact [`AudioTrackClipsDelta`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedAudioClip {
    pub index: usize,
    pub clip: AudioClip,
}

/// Compact reversible clip delta for a single [`zonda_doc::AudioTrack`] affected by a transcript cut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTrackClipsDelta {
    pub track_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_clips: Vec<IndexedAudioClip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inserted_clips: Vec<IndexedAudioClip>,
}

impl AudioTrackClipsDelta {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            track_id,
            removed_clips,
            inserted_clips,
        } = self;
        validate_identifier(track_id, "diff.track_id")?;
        validate_indexed_audio_clips(removed_clips, "diff.removed_audio_clips")?;
        validate_indexed_audio_clips(inserted_clips, "diff.inserted_audio_clips")?;
        Ok(())
    }
}

fn validate_indexed_audio_clips(
    entries: &[IndexedAudioClip],
    field: &'static str,
) -> Result<(), ProtoError> {
    if entries.len() > MAX_AUDIO_CLIPS_PER_TRACK {
        return Err(ProtoError::InvalidField {
            field,
            reason: "audio track delta exceeds maximum allowed clip count",
        });
    }
    let mut prev_index: Option<usize> = None;
    let mut seen_ids = BTreeSet::new();
    for entry in entries {
        let _ = validate_audio_clip_static(&entry.clip)?;
        if let Some(prev) = prev_index
            && entry.index <= prev
        {
            return Err(ProtoError::InvalidField {
                field,
                reason: "audio delta clip indices must be strictly ascending",
            });
        }
        if !seen_ids.insert(entry.clip.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field,
                reason: "duplicate clip id within audio track delta",
            });
        }
        prev_index = Some(entry.index);
    }
    Ok(())
}

impl AudioTrackClipsTransition {
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            track_id,
            old_clips,
            new_clips,
        } = self;
        validate_identifier(track_id, "diff.track_id")?;
        validate_audio_clip_slice_non_overlapping(old_clips)?;
        validate_audio_clip_slice_non_overlapping(new_clips)?;
        Ok(())
    }
}

fn validate_audio_clip_slice_non_overlapping(clips: &[AudioClip]) -> Result<(), ProtoError> {
    if clips.len() > MAX_AUDIO_CLIPS_PER_TRACK {
        return Err(ProtoError::InvalidField {
            field: "diff.audio_clips",
            reason: "audio track transition exceeds maximum allowed clip count",
        });
    }
    let mut seen_ids = BTreeSet::new();
    let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
    for clip in clips {
        let range = validate_audio_clip_static(clip)?;
        if !seen_ids.insert(clip.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "diff.audio_clips",
                reason: "duplicate clip id within audio track transition",
            });
        }
        ranges.push(range);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    for pair in ranges.windows(2) {
        if let (Some(prev), Some(next)) = (pair.first(), pair.get(1))
            && prev.intersects(*next)
        {
            return Err(ProtoError::InvalidField {
                field: "diff.audio_clips",
                reason: "clips within audio track transition must not overlap",
            });
        }
    }
    Ok(())
}

/// Reversible transition for a single [`TimedShapeLayer`] affected by a timeline ripple or transcript cut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimedShapeTransition {
    /// Timed shape interval shifted or trimmed (`old_shape` -> `new_shape`).
    Updated {
        old_shape: Box<TimedShapeLayer>,
        new_shape: Box<TimedShapeLayer>,
    },
    /// Timed shape removed at `index` (fully covered by removed ranges).
    Removed {
        index: usize,
        shape_layer: Box<TimedShapeLayer>,
    },
    /// Timed shape restored at `index` (inverse of [`Self::Removed`]).
    Added {
        index: usize,
        shape_layer: Box<TimedShapeLayer>,
    },
}

impl TimedShapeTransition {
    /// Returns the identifier of the affected [`TimedShapeLayer`].
    pub fn shape_id(&self) -> &str {
        match self {
            Self::Updated {
                old_shape,
                new_shape: _,
            } => &old_shape.id,
            Self::Removed {
                index: _,
                shape_layer,
            }
            | Self::Added {
                index: _,
                shape_layer,
            } => &shape_layer.id,
        }
    }

    /// Returns the exact inverse transition.
    pub fn invert(&self) -> Self {
        match self {
            Self::Updated {
                old_shape,
                new_shape,
            } => Self::Updated {
                old_shape: new_shape.clone(),
                new_shape: old_shape.clone(),
            },
            Self::Removed { index, shape_layer } => Self::Added {
                index: *index,
                shape_layer: shape_layer.clone(),
            },
            Self::Added { index, shape_layer } => Self::Removed {
                index: *index,
                shape_layer: shape_layer.clone(),
            },
        }
    }

    /// Validates all fields of this [`TimedShapeTransition`] statically.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Updated {
                old_shape,
                new_shape,
            } => {
                let _ = old_shape.validate_structure()?;
                let _ = new_shape.validate_structure()?;
                if old_shape.id != new_shape.id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "old_shape.id and new_shape.id must match",
                    });
                }
                Ok(())
            }
            Self::Removed { index, shape_layer } | Self::Added { index, shape_layer } => {
                if *index >= MAX_TIMED_SHAPES_PER_COMPOSITION {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape transition index exceeds maximum timed shapes per composition",
                    });
                }
                let _ = shape_layer.validate_structure()?;
                Ok(())
            }
        }
    }
}

fn validate_timed_shape_transitions(transitions: &[TimedShapeTransition]) -> Result<(), ProtoError> {
    if transitions.len() > MAX_TIMED_SHAPES_PER_COMPOSITION {
        return Err(ProtoError::InvalidField {
            field: "diff.timed_shape_transitions",
            reason: "timed shape transitions exceed maximum timed shapes per composition",
        });
    }
    let mut seen_ids = BTreeSet::new();
    for transition in transitions {
        transition.validate()?;
        if !seen_ids.insert(transition.shape_id()) {
            return Err(ProtoError::InvalidField {
                field: "diff.timed_shape_transitions",
                reason: "duplicate shape_id in timed_shape_transitions",
            });
        }
    }
    Ok(())
}

/// Applies [`TimedShapeTransition`]s forward (`reverted = false`) or inversely (`reverted = true`)
/// onto a composition's timed shape slice with bounds and divergence guards.
pub fn apply_timed_shape_transitions(
    current_shapes: &[TimedShapeLayer],
    transitions: &[TimedShapeTransition],
    reverted: bool,
) -> Result<Vec<TimedShapeLayer>, ProtoError> {
    validate_timed_shape_transitions(transitions)?;
    let mut working = current_shapes.to_vec();
    let ordered: Vec<TimedShapeTransition> = if reverted {
        transitions
            .iter()
            .rev()
            .map(TimedShapeTransition::invert)
            .collect()
    } else {
        transitions.to_vec()
    };
    for transition in ordered {
        match transition {
            TimedShapeTransition::Updated {
                old_shape,
                new_shape,
            } => {
                let Some(target) = working.iter_mut().find(|s| s.id == old_shape.id) else {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape not found during transition replay",
                    });
                };
                if *target != *old_shape {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape diverged from expected state during transition replay",
                    });
                }
                *target = *new_shape;
            }
            TimedShapeTransition::Removed { index, shape_layer } => {
                let Some(existing) = working.get(index) else {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape removal index out of bounds",
                    });
                };
                if *existing != *shape_layer {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape diverged from expected state during removal replay",
                    });
                }
                let _ = working.remove(index);
            }
            TimedShapeTransition::Added { index, shape_layer } => {
                if working.len() >= MAX_TIMED_SHAPES_PER_COMPOSITION {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape insertion exceeds maximum timed shapes per composition",
                    });
                }
                if index > working.len() {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "timed shape insertion index out of bounds",
                    });
                }
                if working.iter().any(|s| s.id == shape_layer.id) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timed_shape_transitions",
                        reason: "duplicate timed shape id during insertion replay",
                    });
                }
                working.insert(index, *shape_layer);
            }
        }
    }
    Ok(working)
}

/// Classification of the revision transition represented by a [`DocumentDiff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Commit,
    Undo,
    Redo,
}

/// Concrete reversible document mutation emitted by `zonda-engine` inside a [`DocumentDiff`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiffOp {
    CompositionCreated {
        composition: Composition,
    },
    CompositionRemoved {
        composition_id: String,
    },
    DeliverableCreated {
        deliverable: Deliverable,
    },
    DeliverableRemoved {
        deliverable_id: String,
    },
    DeliverableRenamed {
        deliverable_id: String,
        old_name: String,
        new_name: String,
    },
    PageRenamed {
        composition_id: String,
        page_id: String,
        old_name: String,
        new_name: String,
    },
    PageAdded {
        composition_id: String,
        index: usize,
        page: Page,
    },
    PageRemoved {
        composition_id: String,
        index: usize,
        page_id: String,
    },
    PageReordered {
        composition_id: String,
        page_id: String,
        from_index: usize,
        to_index: usize,
    },
    LayerAdded {
        composition_id: String,
        page_id: String,
        index: usize,
        layer: Layer,
    },
    LayerRemoved {
        composition_id: String,
        page_id: String,
        index: usize,
        layer_id: String,
    },
    LayerTransformed {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_transform: Transform2D,
        new_transform: Transform2D,
    },
    LayerReordered {
        composition_id: String,
        page_id: String,
        layer_id: String,
        from_index: usize,
        to_index: usize,
    },
    LayerVisibilityChanged {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_visible: bool,
        new_visible: bool,
    },
    LayerLockChanged {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_locked: bool,
        new_locked: bool,
    },
    DocumentReplaced {
        previous: Box<Project>,
        next: Box<Project>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        previous_copy_docs: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        next_copy_docs: BTreeMap<String, String>,
    },
    CopyDocCreated {
        deliverable_id: String,
        copy_doc: CopyDoc,
        content: String,
    },
    CopyDocRemoved {
        deliverable_id: String,
        copy_doc_id: String,
        path: String,
    },
    CompositionResized {
        composition_id: String,
        old_dimensions: CompositionDimensions,
        new_dimensions: CompositionDimensions,
    },
    ProjectExtUpdated {
        namespace: String,
        #[serde(default)]
        old_value: Option<serde_json::Value>,
        #[serde(default)]
        new_value: Option<serde_json::Value>,
    },
    VariableDefined {
        variable: Variable,
    },
    VariableRemoved {
        variable_id: VariableId,
    },
    VariableUpdated {
        variable_id: VariableId,
        old_value: VariableValue,
        new_value: VariableValue,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        old_ext: BTreeMap<String, serde_json::Value>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        new_ext: BTreeMap<String, serde_json::Value>,
    },
    LayerVariableBound {
        composition_id: String,
        page_id: String,
        layer_id: String,
        property: LayerProperty,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_variable_id: Option<VariableId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_variable_id: Option<VariableId>,
    },
    CopyDocUpdated {
        path: String,
        #[serde(default)]
        old_content: Option<String>,
        #[serde(default)]
        new_content: Option<String>,
    },
    TranscriptRegistered {
        transcript: TranscriptAsset,
    },
    TranscriptRemoved {
        transcript_id: String,
    },
    TranscriptDocsUpdated {
        updates: BTreeMap<String, TranscriptDocDelta>,
    },
    TrackAdded {
        composition_id: String,
        index: usize,
        track: Track,
    },
    TrackRemoved {
        composition_id: String,
        index: usize,
        track_id: String,
    },
    ClipTrimmed {
        composition_id: String,
        track_id: String,
        clip_id: String,
        old_timeline_in: Ticks,
        old_duration: Ticks,
        old_source_in: Ticks,
        new_timeline_in: Ticks,
        new_duration: Ticks,
        new_source_in: Ticks,
    },
    ClipSplit {
        composition_id: String,
        track_id: String,
        clip_id: String,
        clip_index: usize,
        old_duration: Ticks,
        left_duration: Ticks,
        right_clip: Clip,
    },
    ClipSplitReverted {
        composition_id: String,
        track_id: String,
        clip_id: String,
        clip_index: usize,
        left_duration: Ticks,
        restored_duration: Ticks,
        right_clip_id: String,
    },
    ClipMoved {
        composition_id: String,
        from_track_id: String,
        from_index: usize,
        to_track_id: String,
        to_index: usize,
        clip_id: String,
        old_timeline_in: Ticks,
        new_timeline_in: Ticks,
    },
    TimelineRippleApplied {
        composition_id: String,
        removed_range: TimeRange,
        track_transitions: Vec<TrackClipsTransition>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        audio_track_transitions: Vec<AudioTrackClipsTransition>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        timed_shape_transitions: Vec<TimedShapeTransition>,
    },
    TranscriptCutApplied {
        composition_id: String,
        transcript_id: String,
        removed_ranges: Vec<TimeRange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        transcript_removed_ranges: Vec<TimeRange>,
        old_timeline_duration: Ticks,
        new_timeline_duration: Ticks,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        track_deltas: Vec<TrackClipsDelta>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        audio_track_deltas: Vec<AudioTrackClipsDelta>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        timed_shape_transitions: Vec<TimedShapeTransition>,
        old_transcript_asset: Box<TranscriptAsset>,
        new_transcript_asset: Box<TranscriptAsset>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed_words: Vec<TranscriptWord>,
        #[serde(default)]
        reverted: bool,
    },
    SmartMediaAdded {
        media: SmartMedia,
    },
    SmartMediaRemoved {
        media_id: String,
    },
    SmartMediaUpdated {
        old_media: SmartMedia,
        new_media: SmartMedia,
    },
    LayerUpdated {
        composition_id: String,
        page_id: String,
        layer_id: String,
        old_layer: Layer,
        new_layer: Layer,
    },
    PageBackgroundUpdated {
        composition_id: String,
        page_id: String,
        old_background: ColorRgba,
        new_background: ColorRgba,
    },
    ClipAdded {
        composition_id: String,
        track_id: String,
        index: usize,
        clip: Clip,
    },
    ClipUpdated {
        composition_id: String,
        track_id: String,
        clip_id: String,
        old_clip: Clip,
        new_clip: Clip,
    },
    ClipRemoved {
        composition_id: String,
        track_id: String,
        index: usize,
        clip: Clip,
    },
    TrackReordered {
        composition_id: String,
        track_id: String,
        from_index: usize,
        to_index: usize,
    },
    TrackVisibilityChanged {
        composition_id: String,
        track_id: String,
        old_visible: bool,
        new_visible: bool,
    },
    TimelineUpdated {
        composition_id: String,
        old_timeline: Timeline,
        new_timeline: Timeline,
    },
    AudioTrackAdded {
        composition_id: String,
        index: usize,
        track: AudioTrack,
    },
    AudioTrackUpdated {
        composition_id: String,
        track_id: String,
        old_track: AudioTrack,
        new_track: AudioTrack,
    },
    AudioTrackRemoved {
        composition_id: String,
        index: usize,
        track: AudioTrack,
    },
    AudioClipAdded {
        composition_id: String,
        track_id: String,
        index: usize,
        clip: AudioClip,
    },
    AudioClipUpdated {
        composition_id: String,
        track_id: String,
        clip_id: String,
        old_clip: AudioClip,
        new_clip: AudioClip,
    },
    AudioClipRemoved {
        composition_id: String,
        track_id: String,
        index: usize,
        clip: AudioClip,
    },
    ProjectTitleUpdated {
        old_title: String,
        new_title: String,
    },
    DeliverableUpdated {
        deliverable_id: String,
        old_deliverable: Deliverable,
        new_deliverable: Deliverable,
    },
    TimedShapeAdded {
        composition_id: String,
        index: usize,
        shape_layer: TimedShapeLayer,
    },
    TimedShapeUpdated {
        composition_id: String,
        shape_id: String,
        old_shape: TimedShapeLayer,
        new_shape: TimedShapeLayer,
    },
    TimedShapeRemoved {
        composition_id: String,
        index: usize,
        shape_layer: TimedShapeLayer,
    },
}

impl DiffOp {
    /// Validates all static field invariants of this [`DiffOp`] exhaustively.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::CompositionCreated { composition } => validate_composition_static(composition),
            Self::CompositionRemoved { composition_id } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                Ok(())
            }
            Self::DeliverableCreated { deliverable } => validate_deliverable_static(deliverable),
            Self::DeliverableRemoved { deliverable_id } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                Ok(())
            }
            Self::DeliverableRenamed {
                deliverable_id,
                old_name,
                new_name,
            } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                validate_label(old_name, "diff.old_name")?;
                validate_label(new_name, "diff.new_name")?;
                Ok(())
            }
            Self::PageRenamed {
                composition_id,
                page_id,
                old_name,
                new_name,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_label(old_name, "diff.old_name")?;
                validate_label(new_name, "diff.new_name")?;
                Ok(())
            }
            Self::PageAdded {
                composition_id,
                index,
                page,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                page.validate_structure()?;
                Ok(())
            }
            Self::PageRemoved {
                composition_id,
                index,
                page_id,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                Ok(())
            }
            Self::PageReordered {
                composition_id,
                page_id,
                from_index,
                to_index,
            } => {
                let _ = (from_index, to_index);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                Ok(())
            }
            Self::LayerAdded {
                composition_id,
                page_id,
                index,
                layer,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_layer_static(layer)?;
                Ok(())
            }
            Self::LayerRemoved {
                composition_id,
                page_id,
                index,
                layer_id,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerTransformed {
                composition_id,
                page_id,
                layer_id,
                old_transform,
                new_transform,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                old_transform.validate()?;
                new_transform.validate()?;
                Ok(())
            }
            Self::LayerReordered {
                composition_id,
                page_id,
                layer_id,
                from_index,
                to_index,
            } => {
                let _ = (from_index, to_index);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerVisibilityChanged {
                composition_id,
                page_id,
                layer_id,
                old_visible,
                new_visible,
            } => {
                let _ = (old_visible, new_visible);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::LayerLockChanged {
                composition_id,
                page_id,
                layer_id,
                old_locked,
                new_locked,
            } => {
                let _ = (old_locked, new_locked);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                Ok(())
            }
            Self::DocumentReplaced {
                previous,
                next,
                previous_copy_docs,
                next_copy_docs,
            } => {
                validate_document_version(previous)?;
                validate_document_version(next)?;
                validate_document_replaced_copy_docs(
                    previous,
                    next,
                    previous_copy_docs,
                    next_copy_docs,
                )?;
                Ok(())
            }
            Self::CopyDocCreated {
                deliverable_id,
                copy_doc,
                content,
            } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                copy_doc.validate()?;
                validate_copy_doc_content(content)?;
                Ok(())
            }
            Self::CopyDocRemoved {
                deliverable_id,
                copy_doc_id,
                path,
            } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                validate_identifier(copy_doc_id, "diff.copy_doc_id")?;
                let _ = validate_copy_doc_rel_path(path)?;
                Ok(())
            }
            Self::CompositionResized {
                composition_id,
                old_dimensions,
                new_dimensions,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                old_dimensions.validate()?;
                new_dimensions.validate()?;
                match (old_dimensions, new_dimensions) {
                    (
                        CompositionDimensions::Static { pages: old_pages },
                        CompositionDimensions::Static { pages: new_pages },
                    ) => {
                        if old_pages.len() != new_pages.len()
                            || old_pages
                                .iter()
                                .zip(new_pages.iter())
                                .any(|(a, b)| a.page_id != b.page_id)
                        {
                            return Err(ProtoError::InvalidField {
                                field: "diff.pages",
                                reason: "old_dimensions and new_dimensions must list identical page_ids",
                            });
                        }
                    }
                    (CompositionDimensions::Timed { .. }, CompositionDimensions::Timed { .. }) => {}
                    (CompositionDimensions::Static { .. }, CompositionDimensions::Timed { .. })
                    | (CompositionDimensions::Timed { .. }, CompositionDimensions::Static { .. }) =>
                    {
                        return Err(ProtoError::InvalidField {
                            field: "diff.dimensions",
                            reason: "old_dimensions and new_dimensions must have matching composition kind",
                        });
                    }
                }
                Ok(())
            }
            Self::ProjectExtUpdated {
                namespace,
                old_value,
                new_value,
            } => {
                validate_ext_namespace(namespace, "diff.namespace")?;
                if let Some(val) = old_value {
                    validate_json_value_depth(val, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
                }
                if let Some(val) = new_value {
                    validate_json_value_depth(val, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
                }
                Ok(())
            }
            Self::VariableDefined { variable } => validate_variable_proto(variable),
            Self::VariableRemoved { variable_id } => {
                variable_id.validate("diff.variable_id")?;
                Ok(())
            }
            Self::VariableUpdated {
                variable_id,
                old_value,
                new_value,
                old_ext,
                new_ext,
            } => {
                variable_id.validate("diff.variable_id")?;
                old_value.validate()?;
                new_value.validate()?;
                if old_value.value_type() != new_value.value_type() {
                    return Err(ProtoError::InvalidField {
                        field: "diff.variable_value",
                        reason: "old_value and new_value must have matching variable types",
                    });
                }
                validate_ext_map_proto(old_ext, "diff.old_ext")?;
                validate_ext_map_proto(new_ext, "diff.new_ext")?;
                Ok(())
            }
            Self::LayerVariableBound {
                composition_id,
                page_id,
                layer_id,
                property,
                old_variable_id,
                new_variable_id,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                match property {
                    LayerProperty::TextColor
                    | LayerProperty::TextFontFamily
                    | LayerProperty::TextFontSize
                    | LayerProperty::TextContent
                    | LayerProperty::Opacity
                    | LayerProperty::ShapeFillColor
                    | LayerProperty::ShapeStrokeColor => {}
                }
                if let Some(var_id) = old_variable_id {
                    var_id.validate("diff.old_variable_id")?;
                }
                if let Some(var_id) = new_variable_id {
                    var_id.validate("diff.new_variable_id")?;
                }
                Ok(())
            }
            Self::CopyDocUpdated {
                path,
                old_content,
                new_content,
            } => {
                let normalized = validate_copy_doc_path(path)?;
                if normalized != *path {
                    return Err(ProtoError::InvalidField {
                        field: "diff.path",
                        reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
                    });
                }
                if let Some(old) = old_content {
                    validate_copy_doc_content(old)?;
                }
                if let Some(new) = new_content {
                    validate_copy_doc_content(new)?;
                }
                Ok(())
            }
            Self::TranscriptRegistered { transcript } => {
                transcript.validate_structure()?;
                Ok(())
            }
            Self::TranscriptRemoved { transcript_id } => {
                validate_identifier(transcript_id, "diff.transcript_id")?;
                Ok(())
            }
            Self::TranscriptDocsUpdated { updates } => {
                if updates.is_empty() || updates.len() > MAX_RESTORE_TRANSCRIPT_DOCS {
                    return Err(ProtoError::InvalidField {
                        field: "diff.updates",
                        reason: "transcript_docs_updated must contain between 1 and MAX_RESTORE_TRANSCRIPT_DOCS entries",
                    });
                }
                for (transcript_id, delta) in updates {
                    validate_identifier(transcript_id, "diff.updates")?;
                    delta.validate(transcript_id)?;
                }
                Ok(())
            }
            Self::TrackAdded {
                composition_id,
                index,
                track,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                track.validate_structure()?;
                Ok(())
            }
            Self::TrackRemoved {
                composition_id,
                index,
                track_id,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                Ok(())
            }
            Self::ClipTrimmed {
                composition_id,
                track_id,
                clip_id,
                old_timeline_in,
                old_duration,
                old_source_in,
                new_timeline_in,
                new_duration,
                new_source_in,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                let _ = validate_clip_bounds_static(
                    *old_timeline_in,
                    *old_duration,
                    *old_source_in,
                    "diff.old_clip",
                )?;
                let _ = validate_clip_bounds_static(
                    *new_timeline_in,
                    *new_duration,
                    *new_source_in,
                    "diff.new_clip",
                )?;
                Ok(())
            }
            Self::ClipSplit {
                composition_id,
                track_id,
                clip_id,
                clip_index,
                old_duration,
                left_duration,
                right_clip,
            } => {
                let _ = clip_index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                if *old_duration <= Ticks::ZERO
                    || *left_duration <= Ticks::ZERO
                    || *left_duration >= *old_duration
                {
                    return Err(ProtoError::InvalidField {
                        field: "diff.left_duration",
                        reason: "left_duration must satisfy 0 < left_duration < old_duration",
                    });
                }
                let _ = validate_clip_static(right_clip)?;
                if right_clip.id == *clip_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.right_clip",
                        reason: "right_clip.id must differ from source clip_id",
                    });
                }
                let combined = left_duration
                    .checked_add(right_clip.duration)
                    .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
                if combined != *old_duration {
                    return Err(ProtoError::InvalidField {
                        field: "diff.right_clip",
                        reason: "left_duration + right_clip.duration must equal old_duration",
                    });
                }
                Ok(())
            }
            Self::ClipSplitReverted {
                composition_id,
                track_id,
                clip_id,
                clip_index,
                left_duration,
                restored_duration,
                right_clip_id,
            } => {
                let _ = clip_index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                validate_identifier(right_clip_id, "diff.right_clip_id")?;
                if right_clip_id == clip_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.right_clip_id",
                        reason: "right_clip_id must differ from source clip_id",
                    });
                }
                if *left_duration <= Ticks::ZERO || *restored_duration <= *left_duration {
                    return Err(ProtoError::InvalidField {
                        field: "diff.restored_duration",
                        reason: "restored_duration must be strictly greater than positive left_duration",
                    });
                }
                Ok(())
            }
            Self::ClipMoved {
                composition_id,
                from_track_id,
                from_index,
                to_track_id,
                to_index,
                clip_id,
                old_timeline_in,
                new_timeline_in,
            } => {
                let _ = (from_index, to_index);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(from_track_id, "diff.from_track_id")?;
                validate_identifier(to_track_id, "diff.to_track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                if *old_timeline_in < Ticks::ZERO || *new_timeline_in < Ticks::ZERO {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timeline_in",
                        reason: "clip timeline_in cannot be negative",
                    });
                }
                Ok(())
            }
            Self::TimelineRippleApplied {
                composition_id,
                removed_range,
                track_transitions,
                audio_track_transitions,
                timed_shape_transitions,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                let _ = validate_positive_nonnegative_range(*removed_range, "diff.removed_range")?;
                if audio_track_transitions.len() > MAX_AUDIO_TRACKS {
                    return Err(ProtoError::InvalidField {
                        field: "diff.audio_track_transitions",
                        reason: "timeline ripple diff exceeds maximum allowed audio tracks",
                    });
                }
                let mut seen_tracks = BTreeSet::new();
                for transition in track_transitions {
                    transition.validate()?;
                    if !seen_tracks.insert(transition.track_id.as_str()) {
                        return Err(ProtoError::InvalidField {
                            field: "diff.track_transitions",
                            reason: "duplicate track_id in timeline ripple diff",
                        });
                    }
                }
                for transition in audio_track_transitions {
                    transition.validate()?;
                    if !seen_tracks.insert(transition.track_id.as_str()) {
                        return Err(ProtoError::InvalidField {
                            field: "diff.audio_track_transitions",
                            reason: "duplicate track_id in timeline ripple diff",
                        });
                    }
                }
                validate_timed_shape_transitions(timed_shape_transitions)?;
                Ok(())
            }
            Self::TranscriptCutApplied {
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
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(transcript_id, "diff.transcript_id")?;
                if removed_ranges.is_empty()
                    || removed_ranges.len() > MAX_TRANSCRIPT_CUT_SPANS.saturating_add(1)
                {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_ranges",
                        reason: "transcript cut diff must contain between 1 and MAX_TRANSCRIPT_CUT_SPANS + 1 removed ranges",
                    });
                }
                let mut prev_end: Option<Ticks> = None;
                for range in removed_ranges {
                    let _ = validate_positive_nonnegative_range(*range, "diff.removed_ranges")?;
                    if let Some(prev) = prev_end
                        && range.start <= prev
                    {
                        return Err(ProtoError::InvalidField {
                            field: "diff.removed_ranges",
                            reason: "transcript cut removed_ranges must be sorted, coalesced, and disjoint",
                        });
                    }
                    prev_end = Some(range.end);
                }
                if transcript_removed_ranges.len() > MAX_TRANSCRIPT_CUT_SPANS.saturating_add(1) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.transcript_removed_ranges",
                        reason: "transcript_removed_ranges exceeds maximum allowed count",
                    });
                }
                let mut prev_tr_end: Option<Ticks> = None;
                for range in transcript_removed_ranges {
                    let _ = validate_positive_nonnegative_range(
                        *range,
                        "diff.transcript_removed_ranges",
                    )?;
                    if let Some(prev) = prev_tr_end
                        && range.start <= prev
                    {
                        return Err(ProtoError::InvalidField {
                            field: "diff.transcript_removed_ranges",
                            reason: "transcript_removed_ranges must be sorted, coalesced, and disjoint",
                        });
                    }
                    prev_tr_end = Some(range.end);
                }
                if transcript_removed_ranges.is_empty() && !removed_words.is_empty() {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "removed_words must be empty when transcript_removed_ranges is empty",
                    });
                }
                if *old_timeline_duration <= Ticks::ZERO || *new_timeline_duration <= Ticks::ZERO {
                    return Err(ProtoError::InvalidField {
                        field: "diff.timeline_duration",
                        reason: "timeline durations must be strictly positive",
                    });
                }
                if audio_track_deltas.len() > MAX_AUDIO_TRACKS {
                    return Err(ProtoError::InvalidField {
                        field: "diff.audio_track_deltas",
                        reason: "transcript cut diff exceeds maximum allowed audio tracks",
                    });
                }
                let mut seen_tracks = BTreeSet::new();
                for delta in track_deltas {
                    delta.validate()?;
                    if !seen_tracks.insert(delta.track_id.as_str()) {
                        return Err(ProtoError::InvalidField {
                            field: "diff.track_deltas",
                            reason: "duplicate track_id in transcript cut diff",
                        });
                    }
                }
                for delta in audio_track_deltas {
                    delta.validate()?;
                    if !seen_tracks.insert(delta.track_id.as_str()) {
                        return Err(ProtoError::InvalidField {
                            field: "diff.audio_track_deltas",
                            reason: "duplicate track_id in transcript cut diff",
                        });
                    }
                }
                validate_timed_shape_transitions(timed_shape_transitions)?;
                old_transcript_asset.validate_structure()?;
                new_transcript_asset.validate_structure()?;
                if old_transcript_asset.id != *transcript_id
                    || new_transcript_asset.id != *transcript_id
                {
                    return Err(ProtoError::InvalidField {
                        field: "diff.transcript_id",
                        reason: "transcript asset IDs must match transcript_id",
                    });
                }
                if old_transcript_asset.asset_path != new_transcript_asset.asset_path {
                    return Err(ProtoError::InvalidField {
                        field: "diff.transcript_asset",
                        reason: "transcript asset_path must remain constant across TranscriptCutApplied",
                    });
                }
                if old_transcript_asset.language != new_transcript_asset.language {
                    return Err(ProtoError::InvalidField {
                        field: "diff.transcript_language",
                        reason: "transcript asset languages must match across TranscriptCutApplied",
                    });
                }
                if removed_words.len() > MAX_TRANSCRIPT_WORDS {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "removed_words exceeds MAX_TRANSCRIPT_WORDS",
                    });
                }
                let mut prev_word_index: Option<u32> = None;
                let mut prev_word_end: Option<Ticks> = None;
                for word in removed_words {
                    word.validate(word.index)?;
                    if let Some(prev_idx) = prev_word_index
                        && word.index <= prev_idx
                    {
                        return Err(ProtoError::InvalidField {
                            field: "diff.removed_words",
                            reason: "removed_words indices must be strictly ascending",
                        });
                    }
                    if let Some(prev_end_tick) = prev_word_end
                        && word.start < prev_end_tick
                    {
                        return Err(ProtoError::InvalidField {
                            field: "diff.removed_words",
                            reason: "removed_words timings must be monotonic and non-overlapping",
                        });
                    }
                    prev_word_index = Some(word.index);
                    prev_word_end = Some(word.end);
                }
                let removed_count =
                    u32::try_from(removed_words.len()).map_err(|_| ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "removed_words count overflow",
                    })?;
                let (before_count, after_count) = if *reverted {
                    (
                        new_transcript_asset.word_count,
                        old_transcript_asset.word_count,
                    )
                } else {
                    (
                        old_transcript_asset.word_count,
                        new_transcript_asset.word_count,
                    )
                };
                if after_count.checked_add(removed_count) != Some(before_count) {
                    return Err(ProtoError::InvalidField {
                        field: "diff.removed_words",
                        reason: "removed_words count must equal transcript word_count difference",
                    });
                }
                Ok(())
            }
            Self::SmartMediaAdded { media } => {
                media.validate()?;
                Ok(())
            }
            Self::SmartMediaRemoved { media_id } => {
                validate_identifier(media_id, "diff.media_id")?;
                Ok(())
            }
            Self::SmartMediaUpdated {
                old_media,
                new_media,
            } => {
                old_media.validate()?;
                new_media.validate()?;
                if old_media.id != new_media.id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.smart_media",
                        reason: "old_media.id and new_media.id must match",
                    });
                }
                if old_media.kind != new_media.kind {
                    return Err(ProtoError::InvalidField {
                        field: "diff.smart_media",
                        reason: "old_media.kind and new_media.kind must match",
                    });
                }
                Ok(())
            }
            Self::LayerUpdated {
                composition_id,
                page_id,
                layer_id,
                old_layer,
                new_layer,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                validate_identifier(layer_id, "diff.layer_id")?;
                validate_layer_static(old_layer)?;
                validate_layer_static(new_layer)?;
                if old_layer.id != *layer_id || new_layer.id != *layer_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.layer_id",
                        reason: "old_layer.id and new_layer.id must match layer_id",
                    });
                }
                Ok(())
            }
            Self::PageBackgroundUpdated {
                composition_id,
                page_id,
                old_background,
                new_background,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(page_id, "diff.page_id")?;
                old_background.validate()?;
                new_background.validate()?;
                Ok(())
            }
            Self::ClipAdded {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                let _ = validate_clip_static(clip)?;
                Ok(())
            }
            Self::ClipUpdated {
                composition_id,
                track_id,
                clip_id,
                old_clip,
                new_clip,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                let _ = validate_clip_static(old_clip)?;
                let _ = validate_clip_static(new_clip)?;
                if old_clip.id != *clip_id || new_clip.id != *clip_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.clip_id",
                        reason: "old_clip.id and new_clip.id must match clip_id",
                    });
                }
                Ok(())
            }
            Self::ClipRemoved {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                let _ = validate_clip_static(clip)?;
                Ok(())
            }
            Self::TrackReordered {
                composition_id,
                track_id,
                from_index,
                to_index,
            } => {
                let _ = (from_index, to_index);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                Ok(())
            }
            Self::TrackVisibilityChanged {
                composition_id,
                track_id,
                old_visible,
                new_visible,
            } => {
                let _ = (old_visible, new_visible);
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                Ok(())
            }
            Self::TimelineUpdated {
                composition_id,
                old_timeline,
                new_timeline,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_timeline_static(old_timeline)?;
                validate_timeline_static(new_timeline)?;
                Ok(())
            }
            Self::AudioTrackAdded {
                composition_id,
                index,
                track,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_audio_track_static(track)?;
                Ok(())
            }
            Self::AudioTrackUpdated {
                composition_id,
                track_id,
                old_track,
                new_track,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_audio_track_static(old_track)?;
                validate_audio_track_static(new_track)?;
                if old_track.id != *track_id || new_track.id != *track_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.track_id",
                        reason: "old_track.id and new_track.id must match track_id",
                    });
                }
                Ok(())
            }
            Self::AudioTrackRemoved {
                composition_id,
                index,
                track,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_audio_track_static(track)?;
                Ok(())
            }
            Self::AudioClipAdded {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                let _ = validate_audio_clip_static(clip)?;
                Ok(())
            }
            Self::AudioClipUpdated {
                composition_id,
                track_id,
                clip_id,
                old_clip,
                new_clip,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                validate_identifier(clip_id, "diff.clip_id")?;
                let _ = validate_audio_clip_static(old_clip)?;
                let _ = validate_audio_clip_static(new_clip)?;
                if old_clip.id != *clip_id || new_clip.id != *clip_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.clip_id",
                        reason: "old_clip.id and new_clip.id must match clip_id",
                    });
                }
                Ok(())
            }
            Self::AudioClipRemoved {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(track_id, "diff.track_id")?;
                let _ = validate_audio_clip_static(clip)?;
                Ok(())
            }
            Self::ProjectTitleUpdated {
                old_title,
                new_title,
            } => {
                validate_label(old_title, "diff.old_title")?;
                validate_label(new_title, "diff.new_title")?;
                Ok(())
            }
            Self::DeliverableUpdated {
                deliverable_id,
                old_deliverable,
                new_deliverable,
            } => {
                validate_identifier(deliverable_id, "diff.deliverable_id")?;
                validate_deliverable_static(old_deliverable)?;
                validate_deliverable_static(new_deliverable)?;
                if old_deliverable.id != *deliverable_id || new_deliverable.id != *deliverable_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.deliverable_id",
                        reason: "old_deliverable.id and new_deliverable.id must match deliverable_id",
                    });
                }
                Ok(())
            }
            Self::TimedShapeAdded {
                composition_id,
                index,
                shape_layer,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                let _ = shape_layer.validate_structure()?;
                Ok(())
            }
            Self::TimedShapeUpdated {
                composition_id,
                shape_id,
                old_shape,
                new_shape,
            } => {
                validate_identifier(composition_id, "diff.composition_id")?;
                validate_identifier(shape_id, "diff.shape_id")?;
                let _ = old_shape.validate_structure()?;
                let _ = new_shape.validate_structure()?;
                if old_shape.id != *shape_id || new_shape.id != *shape_id {
                    return Err(ProtoError::InvalidField {
                        field: "diff.shape_id",
                        reason: "old_shape.id and new_shape.id must match shape_id",
                    });
                }
                Ok(())
            }
            Self::TimedShapeRemoved {
                composition_id,
                index,
                shape_layer,
            } => {
                let _ = index;
                validate_identifier(composition_id, "diff.composition_id")?;
                let _ = shape_layer.validate_structure()?;
                Ok(())
            }
        }
    }
}

/// Monotonically versioned diff emitted on every committed Transaction, Undo, or Redo (ADR-0002).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentDiff {
    pub base_revision: u64,
    pub revision: u64,
    pub kind: DiffKind,
    pub label: String,
    pub ops: Vec<DiffOp>,
}

impl DocumentDiff {
    /// Validates monotonic revision advancement and all contained [`DiffOp`]s exhaustively
    /// against [`ProtoParseLimits::default`].
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.validate_with_limits(ProtoParseLimits::default())
    }

    /// Validates monotonic revision advancement and all contained [`DiffOp`]s exhaustively
    /// against explicit [`ProtoParseLimits`].
    pub fn validate_with_limits(&self, limits: ProtoParseLimits) -> Result<(), ProtoError> {
        let Self {
            base_revision,
            revision,
            kind,
            label,
            ops,
        } = self;
        let ProtoParseLimits {
            max_bytes: _,
            max_depth: _,
            max_commands,
        } = limits;

        match kind {
            DiffKind::Commit | DiffKind::Undo | DiffKind::Redo => {}
        }
        let expected_rev = base_revision
            .checked_add(1)
            .ok_or(ProtoError::InvalidField {
                field: "diff.revision",
                reason: "base_revision overflowed u64",
            })?;
        if *revision != expected_rev {
            return Err(ProtoError::InvalidField {
                field: "diff.revision",
                reason: "revision must equal base_revision + 1",
            });
        }
        validate_label(label, "diff.label")?;
        if ops.is_empty() {
            return Err(ProtoError::InvalidField {
                field: "diff.ops",
                reason: "diff must contain at least one operation",
            });
        }
        if ops.len() > max_commands {
            return Err(ProtoError::TooManyCommands {
                actual: ops.len(),
                max: max_commands,
            });
        }
        for op in ops {
            op.validate()?;
        }
        Ok(())
    }

    /// Serializes this [`DocumentDiff`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`DocumentDiff`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`DocumentDiff`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let diff: Self = decode_bounded_json(bytes, limits)?;
        diff.validate_with_limits(limits)?;
        Ok(diff)
    }

    /// Parses and validates a [`DocumentDiff`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// The undo history can hold a version from before clips had to end inside their source, and must
/// still load. Undo and Redo check the whole Project before they make such a version current.
fn validate_document_version(project: &Project) -> Result<(), DocError> {
    match project.validate() {
        Err(DocError::ClipPastSourceEnd { .. }) => Ok(()),
        other => other,
    }
}
