use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, ParseLimits, read_bounded_file, validate_json_depth,
    validate_label, verify_existing_child_within_root, write_atomic,
};
use zonda_proto::{
    AudioTrackClipsTransition, DEFAULT_MAX_COMMANDS_PER_TX, DiffOp, TimedShapeTransition,
    TrackClipsTransition,
};

use crate::error::EngineError;

/// Local undo/redo history filename stored inside gitignored `<project>/.zonda/`.
pub const UNDO_HISTORY_FILE_NAME: &str = "undo_history.json";

/// Current schema version for `.zonda/undo_history.json`.
pub const HISTORY_SCHEMA_VERSION: u32 = 1;

/// Maximum number of persisted undo/redo entries accepted when loading `.zonda/undo_history.json`.
pub const MAX_HISTORY_ENTRIES: usize = 4096;

/// One atomic reversible Transaction entry stored on the Undo or Redo stack.
///
/// When `inverse_ops` is empty, inverse operations are derived deterministically in reverse order
/// from `forward_ops` (avoiding duplicate copies of full-document payloads in `undo_history.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub label: String,
    pub forward_ops: Vec<DiffOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inverse_ops: Vec<DiffOp>,
    pub previous_updated_at: String,
    pub next_updated_at: String,
}

impl HistoryEntry {
    /// Validates all fields of this [`HistoryEntry`] exhaustively.
    pub fn validate(&self) -> Result<(), EngineError> {
        let Self {
            label,
            forward_ops,
            inverse_ops,
            previous_updated_at,
            next_updated_at,
        } = self;

        validate_label(label, "history.entry.label")?;
        if forward_ops.is_empty() {
            return Err(EngineError::CorruptHistory {
                reason: "history entry must contain at least one forward op",
            });
        }
        if forward_ops.len() > DEFAULT_MAX_COMMANDS_PER_TX {
            return Err(EngineError::CorruptHistory {
                reason: "history entry exceeds maximum operations per transaction",
            });
        }
        if !inverse_ops.is_empty() && forward_ops.len() != inverse_ops.len() {
            return Err(EngineError::CorruptHistory {
                reason: "forward_ops and inverse_ops lengths must match",
            });
        }
        if previous_updated_at.trim().is_empty() || previous_updated_at.contains('\0') {
            return Err(EngineError::CorruptHistory {
                reason: "previous_updated_at timestamp is invalid",
            });
        }
        if next_updated_at.trim().is_empty() || next_updated_at.contains('\0') {
            return Err(EngineError::CorruptHistory {
                reason: "next_updated_at timestamp is invalid",
            });
        }
        for op in forward_ops {
            op.validate()?;
        }
        if inverse_ops.is_empty() {
            if !forward_ops.iter().all(can_derive_inverse_op) {
                return Err(EngineError::CorruptHistory {
                    reason: "history entry omits inverse_ops for a non-invertible forward op",
                });
            }
        } else {
            for op in inverse_ops {
                op.validate()?;
            }
        }
        Ok(())
    }

    /// Returns the inverse operations for this entry, deriving them from `forward_ops`
    /// when `inverse_ops` is omitted.
    pub fn resolved_inverse_ops(&self) -> Result<Vec<DiffOp>, EngineError> {
        if !self.inverse_ops.is_empty() {
            return Ok(self.inverse_ops.clone());
        }
        derive_inverse_ops(&self.forward_ops).ok_or(EngineError::CorruptHistory {
            reason: "cannot derive inverse_ops from forward_ops",
        })
    }
}

pub(crate) fn can_derive_inverse_op(op: &DiffOp) -> bool {
    match op {
        DiffOp::CompositionCreated { composition: _ }
        | DiffOp::DeliverableCreated { deliverable: _ }
        | DiffOp::DeliverableRenamed {
            deliverable_id: _,
            old_name: _,
            new_name: _,
        }
        | DiffOp::PageRenamed {
            composition_id: _,
            page_id: _,
            old_name: _,
            new_name: _,
        }
        | DiffOp::PageAdded {
            composition_id: _,
            index: _,
            page: _,
        }
        | DiffOp::PageReordered {
            composition_id: _,
            page_id: _,
            from_index: _,
            to_index: _,
        }
        | DiffOp::LayerAdded {
            composition_id: _,
            page_id: _,
            index: _,
            layer: _,
        }
        | DiffOp::LayerTransformed {
            composition_id: _,
            page_id: _,
            layer_id: _,
            old_transform: _,
            new_transform: _,
        }
        | DiffOp::LayerReordered {
            composition_id: _,
            page_id: _,
            layer_id: _,
            from_index: _,
            to_index: _,
        }
        | DiffOp::LayerVisibilityChanged {
            composition_id: _,
            page_id: _,
            layer_id: _,
            old_visible: _,
            new_visible: _,
        }
        | DiffOp::LayerLockChanged {
            composition_id: _,
            page_id: _,
            layer_id: _,
            old_locked: _,
            new_locked: _,
        }
        | DiffOp::DocumentReplaced {
            previous: _,
            next: _,
            previous_copy_docs: _,
            next_copy_docs: _,
        }
        | DiffOp::CopyDocCreated {
            deliverable_id: _,
            copy_doc: _,
            content: _,
        }
        | DiffOp::CompositionResized {
            composition_id: _,
            old_dimensions: _,
            new_dimensions: _,
        }
        | DiffOp::ProjectExtUpdated {
            namespace: _,
            old_value: _,
            new_value: _,
        }
        | DiffOp::VariableDefined { variable: _ }
        | DiffOp::VariableUpdated {
            variable_id: _,
            old_value: _,
            new_value: _,
            old_ext: _,
            new_ext: _,
        }
        | DiffOp::LayerVariableBound {
            composition_id: _,
            page_id: _,
            layer_id: _,
            property: _,
            old_variable_id: _,
            new_variable_id: _,
        }
        | DiffOp::CopyDocUpdated {
            path: _,
            old_content: _,
            new_content: _,
        }
        | DiffOp::TranscriptRegistered { transcript: _ }
        | DiffOp::TranscriptDocsUpdated { updates: _ }
        | DiffOp::TrackAdded {
            composition_id: _,
            index: _,
            track: _,
        }
        | DiffOp::ClipTrimmed {
            composition_id: _,
            track_id: _,
            clip_id: _,
            old_timeline_in: _,
            old_duration: _,
            old_source_in: _,
            new_timeline_in: _,
            new_duration: _,
            new_source_in: _,
        }
        | DiffOp::ClipSplit {
            composition_id: _,
            track_id: _,
            clip_id: _,
            clip_index: _,
            old_duration: _,
            left_duration: _,
            right_clip: _,
        }
        | DiffOp::ClipMoved {
            composition_id: _,
            from_track_id: _,
            from_index: _,
            to_track_id: _,
            to_index: _,
            clip_id: _,
            old_timeline_in: _,
            new_timeline_in: _,
        }
        | DiffOp::TimelineRippleApplied {
            composition_id: _,
            removed_range: _,
            track_transitions: _,
            audio_track_transitions: _,
            timed_shape_transitions: _,
        }
        | DiffOp::TranscriptCutApplied {
            composition_id: _,
            transcript_id: _,
            removed_ranges: _,
            transcript_removed_ranges: _,
            old_timeline_duration: _,
            new_timeline_duration: _,
            track_deltas: _,
            audio_track_deltas: _,
            timed_shape_transitions: _,
            old_transcript_asset: _,
            new_transcript_asset: _,
            removed_words: _,
            reverted: _,
        }
        | DiffOp::SmartMediaAdded { media: _ }
        | DiffOp::SmartMediaUpdated {
            old_media: _,
            new_media: _,
        }
        | DiffOp::LayerUpdated {
            composition_id: _,
            page_id: _,
            layer_id: _,
            old_layer: _,
            new_layer: _,
        }
        | DiffOp::PageBackgroundUpdated {
            composition_id: _,
            page_id: _,
            old_background: _,
            new_background: _,
        }
        | DiffOp::ClipAdded {
            composition_id: _,
            track_id: _,
            index: _,
            clip: _,
        }
        | DiffOp::ClipUpdated {
            composition_id: _,
            track_id: _,
            clip_id: _,
            old_clip: _,
            new_clip: _,
        }
        | DiffOp::ClipRemoved {
            composition_id: _,
            track_id: _,
            index: _,
            clip: _,
        }
        | DiffOp::TrackReordered {
            composition_id: _,
            track_id: _,
            from_index: _,
            to_index: _,
        }
        | DiffOp::TrackVisibilityChanged {
            composition_id: _,
            track_id: _,
            old_visible: _,
            new_visible: _,
        }
        | DiffOp::TimelineUpdated {
            composition_id: _,
            old_timeline: _,
            new_timeline: _,
        }
        | DiffOp::AudioTrackAdded {
            composition_id: _,
            index: _,
            track: _,
        }
        | DiffOp::AudioTrackUpdated {
            composition_id: _,
            track_id: _,
            old_track: _,
            new_track: _,
        }
        | DiffOp::AudioTrackRemoved {
            composition_id: _,
            index: _,
            track: _,
        }
        | DiffOp::AudioClipAdded {
            composition_id: _,
            track_id: _,
            index: _,
            clip: _,
        }
        | DiffOp::AudioClipUpdated {
            composition_id: _,
            track_id: _,
            clip_id: _,
            old_clip: _,
            new_clip: _,
        }
        | DiffOp::AudioClipRemoved {
            composition_id: _,
            track_id: _,
            index: _,
            clip: _,
        }
        | DiffOp::ProjectTitleUpdated {
            old_title: _,
            new_title: _,
        }
        | DiffOp::DeliverableUpdated {
            deliverable_id: _,
            old_deliverable: _,
            new_deliverable: _,
        }
        | DiffOp::TimedShapeAdded {
            composition_id: _,
            index: _,
            shape_layer: _,
        }
        | DiffOp::TimedShapeUpdated {
            composition_id: _,
            shape_id: _,
            old_shape: _,
            new_shape: _,
        }
        | DiffOp::TimedShapeRemoved {
            composition_id: _,
            index: _,
            shape_layer: _,
        } => true,
        DiffOp::CompositionRemoved { composition_id: _ }
        | DiffOp::DeliverableRemoved { deliverable_id: _ }
        | DiffOp::SmartMediaRemoved { media_id: _ }
        | DiffOp::PageRemoved {
            composition_id: _,
            index: _,
            page_id: _,
        }
        | DiffOp::LayerRemoved {
            composition_id: _,
            page_id: _,
            index: _,
            layer_id: _,
        }
        | DiffOp::VariableRemoved { variable_id: _ }
        | DiffOp::TranscriptRemoved { transcript_id: _ }
        | DiffOp::TrackRemoved {
            composition_id: _,
            index: _,
            track_id: _,
        }
        | DiffOp::CopyDocRemoved {
            deliverable_id: _,
            copy_doc_id: _,
            path: _,
        }
        | DiffOp::ClipSplitReverted {
            composition_id: _,
            track_id: _,
            clip_id: _,
            clip_index: _,
            left_duration: _,
            restored_duration: _,
            right_clip_id: _,
        } => false,
    }
}

pub(crate) fn derive_inverse_op(op: &DiffOp) -> Option<DiffOp> {
    match op {
        DiffOp::CompositionCreated { composition } => Some(DiffOp::CompositionRemoved {
            composition_id: composition.id.clone(),
        }),
        DiffOp::CompositionRemoved { composition_id: _ } => None,
        DiffOp::DeliverableCreated { deliverable } => Some(DiffOp::DeliverableRemoved {
            deliverable_id: deliverable.id.clone(),
        }),
        DiffOp::DeliverableRemoved { deliverable_id: _ } => None,
        DiffOp::DeliverableRenamed {
            deliverable_id,
            old_name,
            new_name,
        } => Some(DiffOp::DeliverableRenamed {
            deliverable_id: deliverable_id.clone(),
            old_name: new_name.clone(),
            new_name: old_name.clone(),
        }),
        DiffOp::PageRenamed {
            composition_id,
            page_id,
            old_name,
            new_name,
        } => Some(DiffOp::PageRenamed {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            old_name: new_name.clone(),
            new_name: old_name.clone(),
        }),
        DiffOp::PageAdded {
            composition_id,
            index,
            page,
        } => Some(DiffOp::PageRemoved {
            composition_id: composition_id.clone(),
            index: *index,
            page_id: page.id.clone(),
        }),
        DiffOp::PageRemoved {
            composition_id: _,
            index: _,
            page_id: _,
        } => None,
        DiffOp::PageReordered {
            composition_id,
            page_id,
            from_index,
            to_index,
        } => Some(DiffOp::PageReordered {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            from_index: *to_index,
            to_index: *from_index,
        }),
        DiffOp::LayerAdded {
            composition_id,
            page_id,
            index,
            layer,
        } => Some(DiffOp::LayerRemoved {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            index: *index,
            layer_id: layer.id.clone(),
        }),
        DiffOp::LayerRemoved {
            composition_id: _,
            page_id: _,
            index: _,
            layer_id: _,
        } => None,
        DiffOp::LayerTransformed {
            composition_id,
            page_id,
            layer_id,
            old_transform,
            new_transform,
        } => Some(DiffOp::LayerTransformed {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            old_transform: *new_transform,
            new_transform: *old_transform,
        }),
        DiffOp::LayerReordered {
            composition_id,
            page_id,
            layer_id,
            from_index,
            to_index,
        } => Some(DiffOp::LayerReordered {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            from_index: *to_index,
            to_index: *from_index,
        }),
        DiffOp::LayerVisibilityChanged {
            composition_id,
            page_id,
            layer_id,
            old_visible,
            new_visible,
        } => Some(DiffOp::LayerVisibilityChanged {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            old_visible: *new_visible,
            new_visible: *old_visible,
        }),
        DiffOp::LayerLockChanged {
            composition_id,
            page_id,
            layer_id,
            old_locked,
            new_locked,
        } => Some(DiffOp::LayerLockChanged {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            old_locked: *new_locked,
            new_locked: *old_locked,
        }),
        DiffOp::DocumentReplaced {
            previous,
            next,
            previous_copy_docs,
            next_copy_docs,
        } => Some(DiffOp::DocumentReplaced {
            previous: next.clone(),
            next: previous.clone(),
            previous_copy_docs: next_copy_docs.clone(),
            next_copy_docs: previous_copy_docs.clone(),
        }),
        DiffOp::CopyDocCreated {
            deliverable_id,
            copy_doc,
            content: _,
        } => Some(DiffOp::CopyDocRemoved {
            deliverable_id: deliverable_id.clone(),
            copy_doc_id: copy_doc.id.clone(),
            path: copy_doc.path.clone(),
        }),
        DiffOp::CopyDocRemoved {
            deliverable_id: _,
            copy_doc_id: _,
            path: _,
        } => None,
        DiffOp::CompositionResized {
            composition_id,
            old_dimensions,
            new_dimensions,
        } => Some(DiffOp::CompositionResized {
            composition_id: composition_id.clone(),
            old_dimensions: new_dimensions.clone(),
            new_dimensions: old_dimensions.clone(),
        }),
        DiffOp::ProjectExtUpdated {
            namespace,
            old_value,
            new_value,
        } => Some(DiffOp::ProjectExtUpdated {
            namespace: namespace.clone(),
            old_value: new_value.clone(),
            new_value: old_value.clone(),
        }),
        DiffOp::VariableDefined { variable } => Some(DiffOp::VariableRemoved {
            variable_id: variable.id.clone(),
        }),
        DiffOp::VariableRemoved { variable_id: _ } => None,
        DiffOp::VariableUpdated {
            variable_id,
            old_value,
            new_value,
            old_ext,
            new_ext,
        } => Some(DiffOp::VariableUpdated {
            variable_id: variable_id.clone(),
            old_value: new_value.clone(),
            new_value: old_value.clone(),
            old_ext: new_ext.clone(),
            new_ext: old_ext.clone(),
        }),
        DiffOp::LayerVariableBound {
            composition_id,
            page_id,
            layer_id,
            property,
            old_variable_id,
            new_variable_id,
        } => Some(DiffOp::LayerVariableBound {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            property: *property,
            old_variable_id: new_variable_id.clone(),
            new_variable_id: old_variable_id.clone(),
        }),
        DiffOp::CopyDocUpdated {
            path,
            old_content,
            new_content,
        } => Some(DiffOp::CopyDocUpdated {
            path: path.clone(),
            old_content: new_content.clone(),
            new_content: old_content.clone(),
        }),
        DiffOp::TranscriptRegistered { transcript } => Some(DiffOp::TranscriptRemoved {
            transcript_id: transcript.id.clone(),
        }),
        DiffOp::TranscriptRemoved { transcript_id: _ } => None,
        DiffOp::TranscriptDocsUpdated { updates } => {
            let mut inv_updates = std::collections::BTreeMap::new();
            for (transcript_id, delta) in updates {
                inv_updates.insert(transcript_id.clone(), delta.invert().ok()?);
            }
            Some(DiffOp::TranscriptDocsUpdated {
                updates: inv_updates,
            })
        }
        DiffOp::TrackAdded {
            composition_id,
            index,
            track,
        } => Some(DiffOp::TrackRemoved {
            composition_id: composition_id.clone(),
            index: *index,
            track_id: track.id.clone(),
        }),
        DiffOp::TrackRemoved {
            composition_id: _,
            index: _,
            track_id: _,
        } => None,
        DiffOp::ClipTrimmed {
            composition_id,
            track_id,
            clip_id,
            old_timeline_in,
            old_duration,
            old_source_in,
            new_timeline_in,
            new_duration,
            new_source_in,
        } => Some(DiffOp::ClipTrimmed {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            old_timeline_in: *new_timeline_in,
            old_duration: *new_duration,
            old_source_in: *new_source_in,
            new_timeline_in: *old_timeline_in,
            new_duration: *old_duration,
            new_source_in: *old_source_in,
        }),
        DiffOp::ClipSplit {
            composition_id,
            track_id,
            clip_id,
            clip_index,
            old_duration,
            left_duration,
            right_clip,
        } => Some(DiffOp::ClipSplitReverted {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            clip_index: *clip_index,
            left_duration: *left_duration,
            restored_duration: *old_duration,
            right_clip_id: right_clip.id.clone(),
        }),
        DiffOp::ClipSplitReverted {
            composition_id: _,
            track_id: _,
            clip_id: _,
            clip_index: _,
            left_duration: _,
            restored_duration: _,
            right_clip_id: _,
        } => None,
        DiffOp::ClipMoved {
            composition_id,
            from_track_id,
            from_index,
            to_track_id,
            to_index,
            clip_id,
            old_timeline_in,
            new_timeline_in,
        } => Some(DiffOp::ClipMoved {
            composition_id: composition_id.clone(),
            from_track_id: to_track_id.clone(),
            from_index: *to_index,
            to_track_id: from_track_id.clone(),
            to_index: *from_index,
            clip_id: clip_id.clone(),
            old_timeline_in: *new_timeline_in,
            new_timeline_in: *old_timeline_in,
        }),
        DiffOp::TimelineRippleApplied {
            composition_id,
            removed_range,
            track_transitions,
            audio_track_transitions,
            timed_shape_transitions,
        } => Some(DiffOp::TimelineRippleApplied {
            composition_id: composition_id.clone(),
            removed_range: *removed_range,
            track_transitions: track_transitions
                .iter()
                .map(|t| TrackClipsTransition {
                    track_id: t.track_id.clone(),
                    old_clips: t.new_clips.clone(),
                    new_clips: t.old_clips.clone(),
                })
                .collect(),
            audio_track_transitions: audio_track_transitions
                .iter()
                .map(|t| AudioTrackClipsTransition {
                    track_id: t.track_id.clone(),
                    old_clips: t.new_clips.clone(),
                    new_clips: t.old_clips.clone(),
                })
                .collect(),
            timed_shape_transitions: timed_shape_transitions
                .iter()
                .rev()
                .map(TimedShapeTransition::invert)
                .collect(),
        }),
        DiffOp::TranscriptCutApplied {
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
        } => Some(DiffOp::TranscriptCutApplied {
            composition_id: composition_id.clone(),
            transcript_id: transcript_id.clone(),
            removed_ranges: removed_ranges.clone(),
            transcript_removed_ranges: transcript_removed_ranges.clone(),
            old_timeline_duration: *new_timeline_duration,
            new_timeline_duration: *old_timeline_duration,
            track_deltas: track_deltas.clone(),
            audio_track_deltas: audio_track_deltas.clone(),
            timed_shape_transitions: timed_shape_transitions.clone(),
            old_transcript_asset: new_transcript_asset.clone(),
            new_transcript_asset: old_transcript_asset.clone(),
            removed_words: removed_words.clone(),
            reverted: !*reverted,
        }),
        DiffOp::SmartMediaAdded { media } => Some(DiffOp::SmartMediaRemoved {
            media_id: media.id.clone(),
        }),
        DiffOp::SmartMediaRemoved { media_id: _ } => None,
        DiffOp::SmartMediaUpdated {
            old_media,
            new_media,
        } => Some(DiffOp::SmartMediaUpdated {
            old_media: new_media.clone(),
            new_media: old_media.clone(),
        }),
        DiffOp::LayerUpdated {
            composition_id,
            page_id,
            layer_id,
            old_layer,
            new_layer,
        } => Some(DiffOp::LayerUpdated {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            layer_id: layer_id.clone(),
            old_layer: new_layer.clone(),
            new_layer: old_layer.clone(),
        }),
        DiffOp::PageBackgroundUpdated {
            composition_id,
            page_id,
            old_background,
            new_background,
        } => Some(DiffOp::PageBackgroundUpdated {
            composition_id: composition_id.clone(),
            page_id: page_id.clone(),
            old_background: *new_background,
            new_background: *old_background,
        }),
        DiffOp::ClipAdded {
            composition_id,
            track_id,
            index,
            clip,
        } => Some(DiffOp::ClipRemoved {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            index: *index,
            clip: clip.clone(),
        }),
        DiffOp::ClipUpdated {
            composition_id,
            track_id,
            clip_id,
            old_clip,
            new_clip,
        } => Some(DiffOp::ClipUpdated {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            old_clip: new_clip.clone(),
            new_clip: old_clip.clone(),
        }),
        DiffOp::ClipRemoved {
            composition_id,
            track_id,
            index,
            clip,
        } => Some(DiffOp::ClipAdded {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            index: *index,
            clip: clip.clone(),
        }),
        DiffOp::TrackReordered {
            composition_id,
            track_id,
            from_index,
            to_index,
        } => Some(DiffOp::TrackReordered {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            from_index: *to_index,
            to_index: *from_index,
        }),
        DiffOp::TrackVisibilityChanged {
            composition_id,
            track_id,
            old_visible,
            new_visible,
        } => Some(DiffOp::TrackVisibilityChanged {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            old_visible: *new_visible,
            new_visible: *old_visible,
        }),
        DiffOp::TimelineUpdated {
            composition_id,
            old_timeline,
            new_timeline,
        } => Some(DiffOp::TimelineUpdated {
            composition_id: composition_id.clone(),
            old_timeline: new_timeline.clone(),
            new_timeline: old_timeline.clone(),
        }),
        DiffOp::AudioTrackAdded {
            composition_id,
            index,
            track,
        } => Some(DiffOp::AudioTrackRemoved {
            composition_id: composition_id.clone(),
            index: *index,
            track: track.clone(),
        }),
        DiffOp::AudioTrackUpdated {
            composition_id,
            track_id,
            old_track,
            new_track,
        } => Some(DiffOp::AudioTrackUpdated {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            old_track: new_track.clone(),
            new_track: old_track.clone(),
        }),
        DiffOp::AudioTrackRemoved {
            composition_id,
            index,
            track,
        } => Some(DiffOp::AudioTrackAdded {
            composition_id: composition_id.clone(),
            index: *index,
            track: track.clone(),
        }),
        DiffOp::AudioClipAdded {
            composition_id,
            track_id,
            index,
            clip,
        } => Some(DiffOp::AudioClipRemoved {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            index: *index,
            clip: clip.clone(),
        }),
        DiffOp::AudioClipUpdated {
            composition_id,
            track_id,
            clip_id,
            old_clip,
            new_clip,
        } => Some(DiffOp::AudioClipUpdated {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            clip_id: clip_id.clone(),
            old_clip: new_clip.clone(),
            new_clip: old_clip.clone(),
        }),
        DiffOp::AudioClipRemoved {
            composition_id,
            track_id,
            index,
            clip,
        } => Some(DiffOp::AudioClipAdded {
            composition_id: composition_id.clone(),
            track_id: track_id.clone(),
            index: *index,
            clip: clip.clone(),
        }),
        DiffOp::ProjectTitleUpdated {
            old_title,
            new_title,
        } => Some(DiffOp::ProjectTitleUpdated {
            old_title: new_title.clone(),
            new_title: old_title.clone(),
        }),
        DiffOp::DeliverableUpdated {
            deliverable_id,
            old_deliverable,
            new_deliverable,
        } => Some(DiffOp::DeliverableUpdated {
            deliverable_id: deliverable_id.clone(),
            old_deliverable: new_deliverable.clone(),
            new_deliverable: old_deliverable.clone(),
        }),
        DiffOp::TimedShapeAdded {
            composition_id,
            index,
            shape_layer,
        } => Some(DiffOp::TimedShapeRemoved {
            composition_id: composition_id.clone(),
            index: *index,
            shape_layer: shape_layer.clone(),
        }),
        DiffOp::TimedShapeUpdated {
            composition_id,
            shape_id,
            old_shape,
            new_shape,
        } => Some(DiffOp::TimedShapeUpdated {
            composition_id: composition_id.clone(),
            shape_id: shape_id.clone(),
            old_shape: new_shape.clone(),
            new_shape: old_shape.clone(),
        }),
        DiffOp::TimedShapeRemoved {
            composition_id,
            index,
            shape_layer,
        } => Some(DiffOp::TimedShapeAdded {
            composition_id: composition_id.clone(),
            index: *index,
            shape_layer: shape_layer.clone(),
        }),
    }
}

pub(crate) fn derive_inverse_ops(forward_ops: &[DiffOp]) -> Option<Vec<DiffOp>> {
    let mut inverse = Vec::with_capacity(forward_ops.len());
    for op in forward_ops.iter().rev() {
        inverse.push(derive_inverse_op(op)?);
    }
    Some(inverse)
}

#[derive(Serialize)]
pub(crate) struct PersistedHistoryRef<'a> {
    pub schema_version: u32,
    pub revision: u64,
    pub undo_stack: &'a [HistoryEntry],
    pub redo_stack: &'a [HistoryEntry],
}

impl<'a> PersistedHistoryRef<'a> {
    pub(crate) fn new(
        revision: u64,
        undo_stack: &'a [HistoryEntry],
        redo_stack: &'a [HistoryEntry],
    ) -> Result<Self, EngineError> {
        if (!undo_stack.is_empty() || !redo_stack.is_empty()) && revision == 0 {
            return Err(EngineError::CorruptHistory {
                reason: "non-empty undo/redo history cannot have revision 0",
            });
        }
        if undo_stack.len().saturating_add(redo_stack.len()) > MAX_HISTORY_ENTRIES {
            return Err(EngineError::CorruptHistory {
                reason: "persisted undo/redo history exceeds maximum allowed entries",
            });
        }
        Ok(Self {
            schema_version: HISTORY_SCHEMA_VERSION,
            revision,
            undo_stack,
            redo_stack,
        })
    }

    pub(crate) fn to_json_pretty(&self) -> Result<String, EngineError> {
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| EngineError::MalformedHistoryJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }
}

pub(crate) fn estimated_undo_entry_json_bytes(entry: &HistoryEntry) -> Result<usize, EngineError> {
    let rendered = serde_json::to_string_pretty(entry)
        .map_err(|source| EngineError::MalformedHistoryJson { source })?;
    let line_count = rendered
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        .saturating_add(1);
    // Inside `"undo_stack": [...]`, each line is indented by 4 spaces plus a `,\n` separator.
    Ok(rendered
        .len()
        .saturating_add(line_count.saturating_mul(4))
        .saturating_add(2))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PersistedHistory {
    pub schema_version: u32,
    pub revision: u64,
    pub undo_stack: Vec<HistoryEntry>,
    pub redo_stack: Vec<HistoryEntry>,
}

impl PersistedHistory {
    pub(crate) fn empty() -> Self {
        Self {
            schema_version: HISTORY_SCHEMA_VERSION,
            revision: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), EngineError> {
        let Self {
            schema_version,
            revision,
            undo_stack,
            redo_stack,
        } = self;

        if *schema_version != HISTORY_SCHEMA_VERSION {
            return Err(EngineError::UnsupportedHistoryVersion {
                found: *schema_version,
                expected: HISTORY_SCHEMA_VERSION,
            });
        }
        if (!undo_stack.is_empty() || !redo_stack.is_empty()) && *revision == 0 {
            return Err(EngineError::CorruptHistory {
                reason: "non-empty undo/redo history cannot have revision 0",
            });
        }
        if undo_stack.len().saturating_add(redo_stack.len()) > MAX_HISTORY_ENTRIES {
            return Err(EngineError::CorruptHistory {
                reason: "persisted undo/redo history exceeds maximum allowed entries",
            });
        }
        for entry in undo_stack {
            entry.validate()?;
        }
        for entry in redo_stack {
            entry.validate()?;
        }
        Ok(())
    }

    pub(crate) fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ParseLimits,
    ) -> Result<Self, EngineError> {
        if bytes.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            }));
        }
        validate_json_depth(bytes, limits.max_depth)?;
        let text = std::str::from_utf8(bytes)
            .map_err(|source| EngineError::InvalidHistoryUtf8 { source })?;
        let history: Self = serde_json::from_str(text)
            .map_err(|source| EngineError::MalformedHistoryJson { source })?;
        history.validate()?;
        Ok(history)
    }
}

pub(crate) fn verified_internals_dir(canonical_project_dir: &Path) -> Result<PathBuf, EngineError> {
    let Some(internals_dir) =
        verify_existing_child_within_root(canonical_project_dir, INTERNALS_DIR_NAME)?
    else {
        return Err(EngineError::Doc(DocError::NotADirectory {
            path: canonical_project_dir.join(INTERNALS_DIR_NAME),
        }));
    };
    if !internals_dir.is_dir() {
        return Err(EngineError::Doc(DocError::NotADirectory {
            path: internals_dir,
        }));
    }
    Ok(internals_dir)
}

pub(crate) fn load_history_file(
    canonical_project_dir: &Path,
    limits: ParseLimits,
) -> Result<PersistedHistory, EngineError> {
    let internals_dir = verified_internals_dir(canonical_project_dir)?;
    let Some(history_path) =
        verify_existing_child_within_root(&internals_dir, UNDO_HISTORY_FILE_NAME)?
    else {
        return Ok(PersistedHistory::empty());
    };
    if !history_path.is_file() {
        return Err(EngineError::CorruptHistory {
            reason: "undo_history.json is not a regular file",
        });
    }
    let bytes = read_bounded_file(&history_path, limits)?;
    PersistedHistory::from_json_bytes_with_limits(&bytes, limits)
}

pub(crate) fn verify_history_write_target(
    canonical_project_dir: &Path,
) -> Result<PathBuf, EngineError> {
    let internals_dir = verified_internals_dir(canonical_project_dir)?;
    if let Some(existing) =
        verify_existing_child_within_root(&internals_dir, UNDO_HISTORY_FILE_NAME)?
        && !existing.is_file()
    {
        return Err(EngineError::CorruptHistory {
            reason: "undo_history.json is not a regular file",
        });
    }
    Ok(internals_dir)
}

pub(crate) fn save_history_file(
    canonical_project_dir: &Path,
    rendered_json: &str,
) -> Result<PathBuf, EngineError> {
    let internals_dir = verify_history_write_target(canonical_project_dir)?;
    let saved = write_atomic(
        &internals_dir,
        UNDO_HISTORY_FILE_NAME,
        rendered_json.as_bytes(),
    )?;
    Ok(saved)
}
