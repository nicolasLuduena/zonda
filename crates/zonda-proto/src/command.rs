use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable,
    DocError, ExportFormat, Layer, LayerKind, LayerProperty, MAX_AUDIO_CLIPS_PER_TRACK,
    MAX_AUDIO_GAIN, MAX_AUDIO_TRACKS, MAX_CANVAS_DIMENSION, MAX_COPY_DOCS_PER_DELIVERABLE,
    MAX_COPY_DOCS_PER_PROJECT, MAX_SHAPE_DIMENSION, MAX_STATIC_PAGES, MAX_TEXT_LAYER_BYTES, Page,
    Project, ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, SmartMedia, TimedShapeLayer,
    Timeline, Track, TranscriptAsset, TranscriptDocument, Transform2D, Variable, VariableId,
    VariableValue, validate_bcp47_language_tag, validate_copy_doc_content, validate_copy_doc_path,
    validate_ext_map, validate_ext_namespace as doc_validate_ext_namespace, validate_identifier,
    validate_json_value_depth as doc_validate_json_value_depth, validate_label,
};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};

use crate::bounds::{DEFAULT_MAX_PROTO_JSON_DEPTH, ProtoParseLimits, decode_bounded_json};
use crate::error::ProtoError;

/// Maximum number of word or silence spans accepted in a single [`Command::TranscriptCut`].
pub const MAX_TRANSCRIPT_CUT_SPANS: usize = 4_096;

/// Maximum number of transcript document updates permitted in a single
/// [`Command::RestoreTranscriptDocs`] or [`crate::DiffOp::TranscriptDocsUpdated`].
pub const MAX_RESTORE_TRANSCRIPT_DOCS: usize = 256;

/// Cutting mode for [`Command::TranscriptCut`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptCutMode {
    /// Remove the selected word/silence spans and ripple-close gaps across linked tracks.
    DeleteSpans,
    /// Keep only the selected word spans (highlight clip) and ripple-remove everything outside them.
    KeepSpans,
}

/// Exact word-index or silence target within a [`Command::TranscriptCut`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptCutSpan {
    /// Inclusive 0-based word index range `[start_index, end_index]` (`start_index <= end_index`),
    /// resolving directly to the transcript's exact `zonda-time` ticks
    /// `[words[start_index].start, words[end_index].end)`.
    Words { start_index: u32, end_index: u32 },
    /// Exact silence gap in the transcript: when `after_word_index` is `None`, targets leading
    /// silence `[0, words[0].start)`; when `Some(i)`, targets inter-word silence
    /// `[words[i].end, words[i + 1].start)`. Valid only in [`TranscriptCutMode::DeleteSpans`].
    Silence {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_word_index: Option<u32>,
    },
    /// Automatic silence removal targeting all leading and inter-word silence gaps whose exact
    /// `zonda-time` duration is `>= min_duration`. Valid only in [`TranscriptCutMode::DeleteSpans`].
    SilencesOver { min_duration: Ticks },
}

impl TranscriptCutSpan {
    /// Validates all static field invariants of this [`TranscriptCutSpan`] exhaustively.
    pub fn validate(&self, mode: TranscriptCutMode) -> Result<(), ProtoError> {
        match self {
            Self::Words {
                start_index,
                end_index,
            } => {
                if start_index > end_index {
                    return Err(ProtoError::InvalidField {
                        field: "command.spans",
                        reason: "word span start_index must be less than or equal to end_index",
                    });
                }
                Ok(())
            }
            Self::Silence { after_word_index } => {
                let _ = after_word_index;
                match mode {
                    TranscriptCutMode::DeleteSpans => Ok(()),
                    TranscriptCutMode::KeepSpans => Err(ProtoError::InvalidField {
                        field: "command.spans",
                        reason: "silence spans are only valid in delete_spans mode",
                    }),
                }
            }
            Self::SilencesOver { min_duration } => {
                match mode {
                    TranscriptCutMode::DeleteSpans => {}
                    TranscriptCutMode::KeepSpans => {
                        return Err(ProtoError::InvalidField {
                            field: "command.spans",
                            reason: "silences_over spans are only valid in delete_spans mode",
                        });
                    }
                }
                if *min_duration <= Ticks::ZERO {
                    return Err(ProtoError::InvalidField {
                        field: "command.spans",
                        reason: "silences_over min_duration must be strictly positive",
                    });
                }
                Ok(())
            }
        }
    }
}

/// Target for [`Command::RippleDelete`]: either a specific [`Clip`] on a track or an exact
/// half-open [`TimeRange`] (`[start, end)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RippleDeleteTarget {
    /// Removes the named clip on `track_id` and shifts downstream clips left by its exact duration.
    Clip { track_id: String, clip_id: String },
    /// Removes the exact half-open timeline interval `[range.start, range.end)` and shifts
    /// downstream clips left by `range.duration()`. When `track_id` is `Some`, applies only to
    /// that track; when `None`, applies across all timeline tracks and explicit composition
    /// audio tracks.
    Range {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track_id: Option<String>,
        range: TimeRange,
    },
}

impl RippleDeleteTarget {
    /// Validates all static field invariants of this [`RippleDeleteTarget`] exhaustively.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Clip { track_id, clip_id } => {
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                Ok(())
            }
            Self::Range { track_id, range } => {
                if let Some(tid) = track_id {
                    validate_identifier(tid, "command.track_id")?;
                }
                let _ = validate_positive_nonnegative_range(*range, "command.range")?;
                Ok(())
            }
        }
    }
}

/// Explicit stroke mutation payload for [`Command::UpdateShapeLayer`] and [`Command::UpdateTimedShape`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeStrokeUpdate {
    Set { stroke: ShapeStroke },
    Clear,
}

impl ShapeStrokeUpdate {
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Set { stroke } => {
                stroke.validate()?;
                Ok(())
            }
            Self::Clear => Ok(()),
        }
    }
}

/// Explicit Variable binding mutation payload for [`Command::UpdateTimedShape`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum VariableBindingUpdate {
    Set { variable_id: VariableId },
    Clear,
}

impl VariableBindingUpdate {
    pub fn validate(&self, field: &'static str) -> Result<(), ProtoError> {
        match self {
            Self::Set { variable_id } => {
                variable_id.validate(field)?;
                Ok(())
            }
            Self::Clear => Ok(()),
        }
    }
}

const fn default_visible_true() -> bool {
    true
}

const fn default_opacity_one() -> f32 {
    1.0
}

/// A single typed, validated intent describing one atomic edit operation against a Zonda document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Creates a new static or timed [`Composition`] inside `Project.compositions`.
    CreateComposition { composition: Composition },

    /// Creates a new [`Deliverable`] referencing an existing [`zonda_doc::Composition`].
    CreateDeliverable { deliverable: Deliverable },

    /// Renames an existing [`Deliverable`].
    RenameDeliverable {
        deliverable_id: String,
        name: String,
    },

    /// Renames an existing [`zonda_doc::Page`] within a static Composition.
    RenamePage {
        composition_id: String,
        page_id: String,
        name: String,
    },

    /// Adds a new [`Page`] to a static Composition (`index: None` appends at the end; `Some(i)` inserts at `i`).
    AddPage {
        composition_id: String,
        page: Page,
        #[serde(default)]
        index: Option<usize>,
    },

    /// Moves an existing [`Page`] within a static Composition to `to_index`.
    ReorderPage {
        composition_id: String,
        page_id: String,
        to_index: usize,
    },

    /// Adds a new [`Layer`] to a Page (`index: None` appends on top; `Some(i)` inserts at `i`).
    AddLayer {
        composition_id: String,
        page_id: String,
        layer: Layer,
        #[serde(default)]
        index: Option<usize>,
    },

    /// Replaces the 2D affine [`Transform2D`] of an unlocked [`Layer`].
    TransformLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        transform: Transform2D,
    },

    /// Moves an unlocked [`Layer`] to `to_index` in the Page's back-to-front layer order.
    ReorderLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        to_index: usize,
    },

    /// Sets the visibility flag of a [`Layer`].
    SetLayerVisibility {
        composition_id: String,
        page_id: String,
        layer_id: String,
        visible: bool,
    },

    /// Sets the lock flag of a [`Layer`].
    SetLayerLock {
        composition_id: String,
        page_id: String,
        layer_id: String,
        locked: bool,
    },

    /// Atomically replaces the full [`Project`] document state and its attached Copy Docs
    /// (used by Time Travel Snapshot restore).
    RestoreDocument {
        document: Box<Project>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        copy_docs: BTreeMap<String, String>,
    },

    /// Atomically replaces (`Some`) or clears (`None`) a batch of persisted [`TranscriptDocument`]s
    /// in memory and on disk (used alongside [`Command::RestoreDocument`] during Time Travel Snapshot
    /// restore so restoring up to 128 captured + 128 removed transcripts stays within the
    /// transaction command limit).
    RestoreTranscriptDocs {
        transcripts: BTreeMap<String, Option<Box<TranscriptDocument>>>,
    },

    /// Creates a new attached Markdown [`CopyDoc`] on an existing [`Deliverable`] and writes its
    /// initial UTF-8 Markdown content strictly inside `<project>/docs/`.
    CreateCopyDoc {
        deliverable_id: String,
        copy_doc: CopyDoc,
        content: String,
    },

    /// Updates the UTF-8 Markdown content of an existing attached [`CopyDoc`] on a [`Deliverable`].
    UpdateCopyDoc {
        deliverable_id: String,
        copy_doc_id: String,
        content: String,
    },

    /// Resizes all pages of a static [`zonda_doc::Composition`] or the timeline canvas of a timed
    /// [`zonda_doc::Composition`] to `(width, height)`.
    ResizeComposition {
        composition_id: String,
        width: u32,
        height: u32,
    },

    /// Sets or removes a namespaced extension payload under `Project.ext[namespace]`.
    SetProjectExt {
        namespace: String,
        #[serde(default)]
        value: Option<serde_json::Value>,
    },

    /// Defines a new generic [`Variable`] / Token in `Project.variables`.
    DefineVariable { variable: Variable },

    /// Updates the typed [`VariableValue`] (and optionally namespaced `ext` metadata) of an
    /// existing [`Variable`], preserving its [`zonda_doc::VariableType`].
    SetVariable {
        variable_id: VariableId,
        value: VariableValue,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ext: Option<BTreeMap<String, serde_json::Value>>,
    },

    /// Binds (when `Some`) or unbinds (when `None`) a [`LayerProperty`] on an unlocked [`Layer`]
    /// to an existing typed [`Variable`].
    BindLayerVariable {
        composition_id: String,
        page_id: String,
        layer_id: String,
        property: LayerProperty,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variable_id: Option<VariableId>,
    },

    /// Creates or replaces a Markdown Copy Doc strictly under `<project>/docs/*.md`.
    UpsertCopyDoc { path: String, content: String },

    /// Deletes a Markdown Copy Doc strictly under `<project>/docs/*.md`.
    DeleteCopyDoc { path: String },

    /// Registers a persisted [`TranscriptAsset`] under `Project.transcripts`.
    RegisterTranscript { transcript: TranscriptAsset },

    /// Adds a validated [`Track`] (video, overlay, or caption) to a timed Composition's Timeline.
    AddTrack {
        composition_id: String,
        track: Track,
        #[serde(default)]
        index: Option<usize>,
    },

    /// Adjusts an existing timed [`Clip`]'s timeline placement (`timeline_in`, `duration`) and
    /// source-media start (`source_in`) using exact `zonda-time` [`Ticks`], enforcing
    /// `0 <= source_in < source_out <= media_duration` and track non-overlap invariants.
    TrimClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
        timeline_in: Ticks,
        duration: Ticks,
        source_in: Ticks,
    },

    /// Splits an existing timed [`Clip`] at exact Timeline tick `split_at` into two contiguous
    /// clips preserving exact source continuity (zero dropped or duplicated frame ticks).
    SplitClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
        split_at: Ticks,
        new_clip_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_clip_name: Option<String>,
    },

    /// Repositions an existing timed [`Clip`] to exact Timeline start tick `new_timeline_in` on
    /// the same track or another compatible track (`target_track_id`), enforcing track kind
    /// compatibility, timeline bounds, and non-overlap invariants.
    MoveClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_track_id: Option<String>,
        new_timeline_in: Ticks,
    },

    /// Removes a clip or exact [`TimeRange`] and shifts downstream clips left by the exact
    /// removed tick duration without leaving drift or negative timestamps.
    RippleDelete {
        composition_id: String,
        target: RippleDeleteTarget,
    },

    /// Compiles transcript word and/or silence spans into atomic exact-`zonda-time` split +
    /// ripple-delete timeline edits across video, audio, and caption tracks while updating
    /// remaining transcript word timings deterministically.
    TranscriptCut {
        composition_id: String,
        transcript_id: String,
        mode: TranscriptCutMode,
        spans: Vec<TranscriptCutSpan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeline_offset: Option<Ticks>,
    },

    /// Registers a newly imported [`SmartMedia`] record in `Project.media`.
    AddSmartMedia { media: SmartMedia },

    /// Updates an existing [`SmartMedia`] record in `Project.media` (preserving its `id` and
    /// `MediaKind`) — used by Relink Missing Media and Consolidate Media Into Project workflows.
    UpdateSmartMedia { media: SmartMedia },

    /// Updates mutable properties of an unlocked [`Layer`] within a static Page.
    UpdateLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Transform2D>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<LayerKind>,
    },

    /// Removes an unlocked [`Layer`] from a Page and prunes its dangling variable bindings.
    RemoveLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
    },

    /// Removes a Page from a static Composition (refusing to remove the final remaining page).
    RemovePage {
        composition_id: String,
        page_id: String,
    },

    /// Sets the background [`ColorRgba`] of a Page within a static Composition.
    SetPageBackground {
        composition_id: String,
        page_id: String,
        background: ColorRgba,
    },

    /// Adds a new validated [`Clip`] to the end of a timed [`Track`].
    AddClip {
        composition_id: String,
        track_id: String,
        clip: Clip,
    },

    /// Updates mutable properties of an existing timed [`Clip`].
    UpdateClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeline_in: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_in: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        playback_rate: Option<Rational>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Transform2D>,
    },

    /// Removes an existing timed [`Clip`] from a [`Track`].
    RemoveClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
    },

    /// Removes a [`Track`] from a timed Composition's Timeline.
    RemoveTrack {
        composition_id: String,
        track_id: String,
    },

    /// Reorders a [`Track`] within a timed Composition's Timeline.
    ReorderTrack {
        composition_id: String,
        track_id: String,
        to_index: usize,
    },

    /// Sets the visibility flag of a timed [`Track`].
    SetTrackVisibility {
        composition_id: String,
        track_id: String,
        visible: bool,
    },

    /// Updates duration, frame rate, and/or background color of a timed Composition's Timeline.
    UpdateTimeline {
        composition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame_rate: Option<FrameRate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<ColorRgba>,
    },

    /// Adds an [`AudioTrack`] to a timed Composition's audio_tracks list.
    AddAudioTrack {
        composition_id: String,
        track: AudioTrack,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },

    /// Updates mutable properties of an existing [`AudioTrack`].
    UpdateAudioTrack {
        composition_id: String,
        track_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },

    /// Removes an [`AudioTrack`] from a timed Composition's audio_tracks list.
    RemoveAudioTrack {
        composition_id: String,
        track_id: String,
    },

    /// Adds a new validated [`AudioClip`] to the end of an [`AudioTrack`].
    AddAudioClip {
        composition_id: String,
        track_id: String,
        clip: AudioClip,
    },

    /// Updates mutable properties of an existing [`AudioClip`].
    UpdateAudioClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeline_in: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_in: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        playback_rate: Option<Rational>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },

    /// Removes an existing [`AudioClip`] from an [`AudioTrack`].
    RemoveAudioClip {
        composition_id: String,
        track_id: String,
        clip_id: String,
    },

    /// Sets the top-level Project title.
    SetProjectTitle { title: String },

    /// Updates mutable properties of an existing [`Deliverable`].
    UpdateDeliverable {
        deliverable_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        composition_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<ExportFormat>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },

    /// Removes an existing [`Deliverable`] from the Project.
    RemoveDeliverable { deliverable_id: String },

    /// Removes an unreferenced [`Composition`] and cleans up its audio tracks and bindings.
    RemoveComposition { composition_id: String },

    /// Deletes a [`Variable`] and prunes any Layer bindings referencing it.
    DeleteVariable { variable_id: VariableId },

    /// Creates and inserts a new geometric Shape [`Layer`] onto a static [`Page`].
    AddShapeLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        name: String,
        #[serde(default = "default_visible_true")]
        visible: bool,
        #[serde(default)]
        locked: bool,
        #[serde(default = "default_opacity_one")]
        opacity: f32,
        transform: Transform2D,
        shape: ShapeLayer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },

    /// Updates mutable geometric and styling properties of an unlocked Shape [`Layer`].
    UpdateShapeLayer {
        composition_id: String,
        page_id: String,
        layer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geometry: Option<ShapeGeometry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<ShapeFill>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<ShapeStrokeUpdate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corner_radius: Option<f32>,
    },

    /// Adds a validated [`TimedShapeLayer`] overlay to a timed [`Composition`].
    AddTimedShape {
        composition_id: String,
        shape_layer: TimedShapeLayer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },

    /// Updates mutable properties of an unlocked [`TimedShapeLayer`] on a timed [`Composition`].
    UpdateTimedShape {
        composition_id: String,
        shape_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeline_in: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<Ticks>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visible: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Transform2D>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geometry: Option<ShapeGeometry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<ShapeFill>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<ShapeStrokeUpdate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corner_radius: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill_variable: Option<VariableBindingUpdate>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke_variable: Option<VariableBindingUpdate>,
    },

    /// Removes an unlocked [`TimedShapeLayer`] from a timed [`Composition`].
    RemoveTimedShape {
        composition_id: String,
        shape_id: String,
    },

    /// Toggles the lock state of a [`TimedShapeLayer`] inside a timed [`Composition`].
    SetTimedShapeLock {
        composition_id: String,
        shape_id: String,
        locked: bool,
    },
}

impl Command {
    /// Validates all static field invariants of this [`Command`] exhaustively.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::CreateComposition { composition } => validate_composition_static(composition),
            Self::CreateDeliverable { deliverable } => validate_deliverable_static(deliverable),
            Self::RenameDeliverable {
                deliverable_id,
                name,
            } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                validate_label(name, "command.name")?;
                Ok(())
            }
            Self::RenamePage {
                composition_id,
                page_id,
                name,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_label(name, "command.name")?;
                Ok(())
            }
            Self::AddPage {
                composition_id,
                page,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                page.validate_structure()?;
                Ok(())
            }
            Self::ReorderPage {
                composition_id,
                page_id,
                to_index,
            } => {
                let _ = to_index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                Ok(())
            }
            Self::AddLayer {
                composition_id,
                page_id,
                layer,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_layer_static(layer)?;
                Ok(())
            }
            Self::TransformLayer {
                composition_id,
                page_id,
                layer_id,
                transform,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                transform.validate()?;
                Ok(())
            }
            Self::ReorderLayer {
                composition_id,
                page_id,
                layer_id,
                to_index,
            } => {
                let _ = to_index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::SetLayerVisibility {
                composition_id,
                page_id,
                layer_id,
                visible,
            } => {
                let _ = visible;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::SetLayerLock {
                composition_id,
                page_id,
                layer_id,
                locked,
            } => {
                let _ = locked;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::RestoreDocument {
                document,
                copy_docs,
            } => {
                document.validate()?;
                validate_copy_docs_map(document, copy_docs)?;
                Ok(())
            }
            Self::RestoreTranscriptDocs { transcripts } => {
                if transcripts.is_empty() || transcripts.len() > MAX_RESTORE_TRANSCRIPT_DOCS {
                    return Err(ProtoError::InvalidField {
                        field: "command.transcripts",
                        reason: "restore_transcript_docs must contain between 1 and MAX_RESTORE_TRANSCRIPT_DOCS entries",
                    });
                }
                for (transcript_id, transcript) in transcripts {
                    validate_identifier(transcript_id, "command.transcripts")?;
                    if let Some(doc) = transcript {
                        doc.validate()?;
                        if doc.id != *transcript_id {
                            return Err(ProtoError::InvalidField {
                                field: "command.transcripts",
                                reason: "transcript document id must match transcript_id key",
                            });
                        }
                    }
                }
                Ok(())
            }
            Self::CreateCopyDoc {
                deliverable_id,
                copy_doc,
                content,
            } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                copy_doc.validate()?;
                validate_copy_doc_content(content)?;
                Ok(())
            }
            Self::UpdateCopyDoc {
                deliverable_id,
                copy_doc_id,
                content,
            } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                validate_identifier(copy_doc_id, "command.copy_doc_id")?;
                validate_copy_doc_content(content)?;
                Ok(())
            }
            Self::ResizeComposition {
                composition_id,
                width,
                height,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_canvas_dimensions(*width, *height, "command.dimensions")?;
                Ok(())
            }
            Self::SetProjectExt { namespace, value } => {
                validate_ext_namespace(namespace, "command.namespace")?;
                if let Some(val) = value {
                    validate_json_value_depth(val, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
                }
                Ok(())
            }
            Self::DefineVariable { variable } => {
                validate_variable_proto(variable)?;
                Ok(())
            }
            Self::SetVariable {
                variable_id,
                value,
                ext,
            } => {
                variable_id.validate("command.variable_id")?;
                value.validate()?;
                if let Some(map) = ext {
                    validate_ext_map_proto(map, "command.ext")?;
                }
                Ok(())
            }
            Self::BindLayerVariable {
                composition_id,
                page_id,
                layer_id,
                property,
                variable_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                match property {
                    LayerProperty::TextColor
                    | LayerProperty::TextFontFamily
                    | LayerProperty::TextFontSize
                    | LayerProperty::TextContent
                    | LayerProperty::Opacity
                    | LayerProperty::ShapeFillColor
                    | LayerProperty::ShapeStrokeColor => {}
                }
                if let Some(var_id) = variable_id {
                    var_id.validate("command.variable_id")?;
                }
                Ok(())
            }
            Self::UpsertCopyDoc { path, content } => {
                let normalized = validate_copy_doc_path(path)?;
                if normalized != *path {
                    return Err(ProtoError::InvalidField {
                        field: "command.path",
                        reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
                    });
                }
                validate_copy_doc_content(content)?;
                Ok(())
            }
            Self::DeleteCopyDoc { path } => {
                let normalized = validate_copy_doc_path(path)?;
                if normalized != *path {
                    return Err(ProtoError::InvalidField {
                        field: "command.path",
                        reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
                    });
                }
                Ok(())
            }
            Self::RegisterTranscript { transcript } => {
                transcript.validate_structure()?;
                Ok(())
            }
            Self::AddTrack {
                composition_id,
                track,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                track.validate_structure()?;
                Ok(())
            }
            Self::TrimClip {
                composition_id,
                track_id,
                clip_id,
                timeline_in,
                duration,
                source_in,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                let _ =
                    validate_clip_bounds_static(*timeline_in, *duration, *source_in, "command")?;
                Ok(())
            }
            Self::SplitClip {
                composition_id,
                track_id,
                clip_id,
                split_at,
                new_clip_id,
                new_clip_name,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                if *split_at < Ticks::ZERO {
                    return Err(ProtoError::InvalidField {
                        field: "command.split_at",
                        reason: "split_at tick cannot be negative",
                    });
                }
                validate_identifier(new_clip_id, "command.new_clip_id")?;
                if new_clip_id == clip_id {
                    return Err(ProtoError::InvalidField {
                        field: "command.new_clip_id",
                        reason: "new_clip_id must differ from source clip_id",
                    });
                }
                if let Some(name) = new_clip_name {
                    validate_label(name, "command.new_clip_name")?;
                }
                Ok(())
            }
            Self::MoveClip {
                composition_id,
                track_id,
                clip_id,
                target_track_id,
                new_timeline_in,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                if let Some(target) = target_track_id {
                    validate_identifier(target, "command.target_track_id")?;
                }
                if *new_timeline_in < Ticks::ZERO {
                    return Err(ProtoError::InvalidField {
                        field: "command.new_timeline_in",
                        reason: "new_timeline_in cannot be negative",
                    });
                }
                Ok(())
            }
            Self::RippleDelete {
                composition_id,
                target,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                target.validate()?;
                Ok(())
            }
            Self::TranscriptCut {
                composition_id,
                transcript_id,
                mode,
                spans,
                timeline_offset,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(transcript_id, "command.transcript_id")?;
                match mode {
                    TranscriptCutMode::DeleteSpans | TranscriptCutMode::KeepSpans => {}
                }
                if spans.is_empty() {
                    return Err(ProtoError::InvalidField {
                        field: "command.spans",
                        reason: "transcript cut must specify at least one word or silence span",
                    });
                }
                if spans.len() > MAX_TRANSCRIPT_CUT_SPANS {
                    return Err(ProtoError::InvalidField {
                        field: "command.spans",
                        reason: "transcript cut exceeds maximum allowed span count",
                    });
                }
                for span in spans {
                    span.validate(*mode)?;
                }
                if let Some(offset) = timeline_offset
                    && *offset < Ticks::ZERO
                {
                    return Err(ProtoError::InvalidField {
                        field: "command.timeline_offset",
                        reason: "timeline_offset cannot be negative",
                    });
                }
                Ok(())
            }
            Self::AddSmartMedia { media } | Self::UpdateSmartMedia { media } => {
                media.validate()?;
                Ok(())
            }
            Self::UpdateLayer {
                composition_id,
                page_id,
                layer_id,
                name,
                opacity,
                transform,
                content,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(opacity) = opacity {
                    validate_opacity_proto(*opacity, "command.opacity")?;
                }
                if let Some(transform) = transform {
                    transform.validate()?;
                }
                if let Some(content) = content {
                    validate_layer_content_static(content)?;
                }
                Ok(())
            }
            Self::RemoveLayer {
                composition_id,
                page_id,
                layer_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                Ok(())
            }
            Self::RemovePage {
                composition_id,
                page_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                Ok(())
            }
            Self::SetPageBackground {
                composition_id,
                page_id,
                background,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                background.validate()?;
                Ok(())
            }
            Self::AddClip {
                composition_id,
                track_id,
                clip,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                let _ = validate_clip_static(clip)?;
                Ok(())
            }
            Self::UpdateClip {
                composition_id,
                track_id,
                clip_id,
                name,
                media_id,
                timeline_in,
                duration,
                source_in,
                playback_rate,
                opacity,
                transform,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(media_id) = media_id {
                    validate_identifier(media_id, "command.media_id")?;
                }
                if let Some(timeline_in) = timeline_in {
                    validate_non_negative_ticks(*timeline_in, "command.timeline_in")?;
                }
                if let Some(duration) = duration {
                    validate_positive_ticks(*duration, "command.duration")?;
                }
                if let Some(source_in) = source_in {
                    validate_non_negative_ticks(*source_in, "command.source_in")?;
                }
                if let Some(playback_rate) = playback_rate {
                    validate_positive_rational_proto(*playback_rate, "command.playback_rate")?;
                }
                if let Some(opacity) = opacity {
                    validate_opacity_proto(*opacity, "command.opacity")?;
                }
                if let Some(transform) = transform {
                    transform.validate()?;
                }
                Ok(())
            }
            Self::RemoveClip {
                composition_id,
                track_id,
                clip_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                Ok(())
            }
            Self::RemoveTrack {
                composition_id,
                track_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                Ok(())
            }
            Self::ReorderTrack {
                composition_id,
                track_id,
                to_index,
            } => {
                let _ = to_index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                Ok(())
            }
            Self::SetTrackVisibility {
                composition_id,
                track_id,
                visible,
            } => {
                let _ = visible;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                Ok(())
            }
            Self::UpdateTimeline {
                composition_id,
                duration,
                frame_rate,
                background,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                if let Some(duration) = duration {
                    validate_positive_ticks(*duration, "command.duration")?;
                }
                if let Some(frame_rate) = frame_rate {
                    frame_rate
                        .validate()
                        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
                }
                if let Some(background) = background {
                    background.validate()?;
                }
                Ok(())
            }
            Self::AddAudioTrack {
                composition_id,
                track,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_audio_track_static(track)?;
                Ok(())
            }
            Self::UpdateAudioTrack {
                composition_id,
                track_id,
                name,
                gain,
                muted,
            } => {
                let _ = muted;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(gain) = gain {
                    validate_gain_proto(*gain, "command.gain")?;
                }
                Ok(())
            }
            Self::RemoveAudioTrack {
                composition_id,
                track_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                Ok(())
            }
            Self::AddAudioClip {
                composition_id,
                track_id,
                clip,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                let _ = validate_audio_clip_static(clip)?;
                Ok(())
            }
            Self::UpdateAudioClip {
                composition_id,
                track_id,
                clip_id,
                name,
                media_id,
                timeline_in,
                duration,
                source_in,
                playback_rate,
                gain,
                muted,
            } => {
                let _ = muted;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(media_id) = media_id {
                    validate_identifier(media_id, "command.media_id")?;
                }
                if let Some(timeline_in) = timeline_in {
                    validate_non_negative_ticks(*timeline_in, "command.timeline_in")?;
                }
                if let Some(duration) = duration {
                    validate_positive_ticks(*duration, "command.duration")?;
                }
                if let Some(source_in) = source_in {
                    validate_non_negative_ticks(*source_in, "command.source_in")?;
                }
                if let Some(playback_rate) = playback_rate {
                    validate_positive_rational_proto(*playback_rate, "command.playback_rate")?;
                }
                if let Some(gain) = gain {
                    validate_gain_proto(*gain, "command.gain")?;
                }
                Ok(())
            }
            Self::RemoveAudioClip {
                composition_id,
                track_id,
                clip_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(track_id, "command.track_id")?;
                validate_identifier(clip_id, "command.clip_id")?;
                Ok(())
            }
            Self::SetProjectTitle { title } => {
                validate_label(title, "command.title")?;
                Ok(())
            }
            Self::UpdateDeliverable {
                deliverable_id,
                name,
                composition_id,
                format,
                width,
                height,
            } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(composition_id) = composition_id {
                    validate_identifier(composition_id, "command.composition_id")?;
                }
                if let Some(format) = format {
                    match format {
                        ExportFormat::Png
                        | ExportFormat::Jpg
                        | ExportFormat::Webp
                        | ExportFormat::Pdf
                        | ExportFormat::Mp4 => {}
                    }
                }
                if let Some(width) = width {
                    validate_optional_dimension(*width, "command.width")?;
                }
                if let Some(height) = height {
                    validate_optional_dimension(*height, "command.height")?;
                }
                Ok(())
            }
            Self::RemoveDeliverable { deliverable_id } => {
                validate_identifier(deliverable_id, "command.deliverable_id")?;
                Ok(())
            }
            Self::RemoveComposition { composition_id } => {
                validate_identifier(composition_id, "command.composition_id")?;
                Ok(())
            }
            Self::DeleteVariable { variable_id } => {
                variable_id.validate("command.variable_id")?;
                Ok(())
            }
            Self::AddShapeLayer {
                composition_id,
                page_id,
                layer_id,
                name,
                visible,
                locked,
                opacity,
                transform,
                shape,
                index,
            } => {
                let _ = (visible, locked, index);
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                validate_label(name, "command.name")?;
                validate_opacity_proto(*opacity, "command.opacity")?;
                transform.validate()?;
                shape.validate()?;
                Ok(())
            }
            Self::UpdateShapeLayer {
                composition_id,
                page_id,
                layer_id,
                geometry,
                fill,
                stroke,
                corner_radius,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(page_id, "command.page_id")?;
                validate_identifier(layer_id, "command.layer_id")?;
                if let Some(geom) = geometry {
                    geom.validate()?;
                }
                if let Some(fill) = fill {
                    fill.validate()?;
                }
                if let Some(stroke_upd) = stroke {
                    stroke_upd.validate()?;
                }
                if let Some(r) = corner_radius {
                    validate_corner_radius_proto(*r, "command.corner_radius")?;
                }
                Ok(())
            }
            Self::AddTimedShape {
                composition_id,
                shape_layer,
                index,
            } => {
                let _ = index;
                validate_identifier(composition_id, "command.composition_id")?;
                let _ = shape_layer.validate_structure()?;
                Ok(())
            }
            Self::UpdateTimedShape {
                composition_id,
                shape_id,
                name,
                timeline_in,
                duration,
                visible,
                opacity,
                transform,
                geometry,
                fill,
                stroke,
                corner_radius,
                fill_variable,
                stroke_variable,
            } => {
                let _ = visible;
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(shape_id, "command.shape_id")?;
                if let Some(name) = name {
                    validate_label(name, "command.name")?;
                }
                if let Some(t_in) = timeline_in {
                    validate_non_negative_ticks(*t_in, "command.timeline_in")?;
                }
                if let Some(dur) = duration {
                    validate_positive_ticks(*dur, "command.duration")?;
                }
                if let Some(op) = opacity {
                    validate_opacity_proto(*op, "command.opacity")?;
                }
                if let Some(tr) = transform {
                    tr.validate()?;
                }
                if let Some(geom) = geometry {
                    geom.validate()?;
                }
                if let Some(fill) = fill {
                    fill.validate()?;
                }
                if let Some(stroke_upd) = stroke {
                    stroke_upd.validate()?;
                }
                if let Some(r) = corner_radius {
                    validate_corner_radius_proto(*r, "command.corner_radius")?;
                }
                if let Some(fv) = fill_variable {
                    fv.validate("command.fill_variable")?;
                }
                if let Some(sv) = stroke_variable {
                    sv.validate("command.stroke_variable")?;
                }
                Ok(())
            }
            Self::RemoveTimedShape {
                composition_id,
                shape_id,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(shape_id, "command.shape_id")?;
                Ok(())
            }
            Self::SetTimedShapeLock {
                composition_id,
                shape_id,
                locked: _,
            } => {
                validate_identifier(composition_id, "command.composition_id")?;
                validate_identifier(shape_id, "command.shape_id")?;
                Ok(())
            }
        }
    }

    /// Serializes this [`Command`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`Command`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`Command`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let cmd: Self = decode_bounded_json(bytes, limits)?;
        cmd.validate()?;
        Ok(cmd)
    }

    /// Parses and validates a [`Command`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// An atomic, all-or-nothing batch of one or more [`Command`]s executed through `zonda-engine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    pub label: String,
    pub commands: Vec<Command>,
}

impl Transaction {
    /// Constructs and validates a multi-command [`Transaction`] against [`ProtoParseLimits::default`].
    pub fn new(label: impl Into<String>, commands: Vec<Command>) -> Result<Self, ProtoError> {
        let tx = Self {
            label: label.into(),
            commands,
        };
        tx.validate()?;
        Ok(tx)
    }

    /// Constructs and validates a single-command [`Transaction`].
    pub fn single(label: impl Into<String>, command: Command) -> Result<Self, ProtoError> {
        Self::new(label, vec![command])
    }

    /// Validates this [`Transaction`] against [`ProtoParseLimits::default`].
    pub fn validate(&self) -> Result<(), ProtoError> {
        self.validate_with_limits(ProtoParseLimits::default())
    }

    /// Validates this [`Transaction`] exhaustively against explicit [`ProtoParseLimits`].
    pub fn validate_with_limits(&self, limits: ProtoParseLimits) -> Result<(), ProtoError> {
        let Self { label, commands } = self;
        let ProtoParseLimits {
            max_bytes: _,
            max_depth: _,
            max_commands,
        } = limits;

        validate_label(label, "transaction.label")?;
        if commands.is_empty() {
            return Err(ProtoError::EmptyTransaction);
        }
        if commands.len() > max_commands {
            return Err(ProtoError::TooManyCommands {
                actual: commands.len(),
                max: max_commands,
            });
        }
        for cmd in commands {
            cmd.validate()?;
        }
        Ok(())
    }

    /// Serializes this [`Transaction`] as deterministic pretty-printed JSON with a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, ProtoError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| ProtoError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses and validates a [`Transaction`] from untrusted bytes using [`ProtoParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        Self::from_json_bytes_with_limits(bytes, ProtoParseLimits::default())
    }

    /// Parses and validates a [`Transaction`] from untrusted bytes with explicit [`ProtoParseLimits`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ProtoParseLimits,
    ) -> Result<Self, ProtoError> {
        let tx: Self = decode_bounded_json(bytes, limits)?;
        tx.validate_with_limits(limits)?;
        Ok(tx)
    }

    /// Parses and validates a [`Transaction`] from an untrusted UTF-8 JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, ProtoError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

pub(crate) fn validate_canvas_dimensions(
    width: u32,
    height: u32,
    field: &'static str,
) -> Result<(), ProtoError> {
    if width == 0 || height == 0 {
        return Err(ProtoError::InvalidField {
            field,
            reason: "width and height must be greater than zero",
        });
    }
    if width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field,
            reason: "dimensions exceed maximum supported canvas size",
        });
    }
    Ok(())
}

pub(crate) fn validate_ext_namespace(
    namespace: &str,
    field: &'static str,
) -> Result<(), ProtoError> {
    doc_validate_ext_namespace(namespace, field).map_err(|err| match err {
        DocError::InvalidField { field, reason } => ProtoError::InvalidField { field, reason },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_json_value_depth(
    value: &serde_json::Value,
    max_depth: usize,
) -> Result<(), ProtoError> {
    doc_validate_json_value_depth(value, max_depth).map_err(|err| match err {
        DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_ext_map_proto(
    ext: &BTreeMap<String, serde_json::Value>,
    field: &'static str,
) -> Result<(), ProtoError> {
    validate_ext_map(ext, field, DEFAULT_MAX_PROTO_JSON_DEPTH).map_err(|err| match err {
        DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
        DocError::InvalidField { field, reason } => ProtoError::InvalidField { field, reason },
        other => ProtoError::Doc(other),
    })
}

pub(crate) fn validate_variable_proto(variable: &Variable) -> Result<(), ProtoError> {
    variable
        .validate_with_depth(DEFAULT_MAX_PROTO_JSON_DEPTH)
        .map_err(|err| match err {
            DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
            other => ProtoError::Doc(other),
        })
}

pub(crate) fn validate_copy_docs_map(
    project: &Project,
    copy_docs: &BTreeMap<String, String>,
) -> Result<(), ProtoError> {
    if copy_docs.len() > MAX_COPY_DOCS_PER_PROJECT {
        return Err(ProtoError::InvalidField {
            field: "copy_docs",
            reason: "project exceeds maximum allowed Copy Docs",
        });
    }
    for (path, content) in copy_docs {
        let normalized = validate_copy_doc_path(path)?;
        if normalized != *path {
            return Err(ProtoError::InvalidField {
                field: "copy_docs",
                reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
            });
        }
        validate_copy_doc_content(content)?;
    }

    for deliverable in project.deliverables.values() {
        for doc in &deliverable.copy_docs {
            if !copy_docs.contains_key(doc.path.as_str()) {
                return Err(ProtoError::InvalidField {
                    field: "copy_docs",
                    reason: "copy_docs map must contain all attached CopyDoc paths in project",
                });
            }
        }
    }

    Ok(())
}

/// Validates delta `previous_copy_docs` / `next_copy_docs` maps on [`crate::DiffOp::DocumentReplaced`].
///
/// Unchanged Copy Docs attached in both `previous` and `next` may be omitted from both maps so
/// undo history stays proportional to the change rather than duplicating every unchanged file.
pub(crate) fn validate_document_replaced_copy_docs(
    previous: &Project,
    next: &Project,
    previous_copy_docs: &BTreeMap<String, String>,
    next_copy_docs: &BTreeMap<String, String>,
) -> Result<(), ProtoError> {
    if previous_copy_docs.len() > MAX_COPY_DOCS_PER_PROJECT
        || next_copy_docs.len() > MAX_COPY_DOCS_PER_PROJECT
    {
        return Err(ProtoError::InvalidField {
            field: "diff.copy_docs",
            reason: "copy_docs delta exceeds maximum allowed Copy Docs",
        });
    }
    for (path, content) in previous_copy_docs {
        let normalized = validate_copy_doc_path(path)?;
        if normalized != *path {
            return Err(ProtoError::InvalidField {
                field: "diff.previous_copy_docs",
                reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
            });
        }
        validate_copy_doc_content(content)?;
    }
    for (path, content) in next_copy_docs {
        let normalized = validate_copy_doc_path(path)?;
        if normalized != *path {
            return Err(ProtoError::InvalidField {
                field: "diff.next_copy_docs",
                reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
            });
        }
        validate_copy_doc_content(content)?;
    }

    let prev_attached: BTreeSet<&str> = previous
        .deliverables
        .values()
        .flat_map(|d| d.copy_docs.iter().map(|c| c.path.as_str()))
        .collect();
    let next_attached: BTreeSet<&str> = next
        .deliverables
        .values()
        .flat_map(|d| d.copy_docs.iter().map(|c| c.path.as_str()))
        .collect();

    // Every removed attached path (in prev_attached \ next_attached) must carry its old content.
    for path in prev_attached.difference(&next_attached) {
        if !previous_copy_docs.contains_key(*path) {
            return Err(ProtoError::InvalidField {
                field: "diff.previous_copy_docs",
                reason: "removed CopyDoc path missing from previous_copy_docs",
            });
        }
    }

    // Every added attached path (in next_attached \ prev_attached) must carry its new content.
    for path in next_attached.difference(&prev_attached) {
        if !next_copy_docs.contains_key(*path) {
            return Err(ProtoError::InvalidField {
                field: "diff.next_copy_docs",
                reason: "added CopyDoc path missing from next_copy_docs",
            });
        }
    }

    // For paths attached in both projects, either both old and new contents are present or neither.
    for path in prev_attached.intersection(&next_attached) {
        let in_prev = previous_copy_docs.contains_key(*path);
        let in_next = next_copy_docs.contains_key(*path);
        if in_prev != in_next {
            return Err(ProtoError::InvalidField {
                field: "diff.copy_docs",
                reason: "shared CopyDoc path must be present in both previous_copy_docs and next_copy_docs or omitted from both",
            });
        }
    }

    Ok(())
}

pub(crate) fn validate_composition_static(composition: &Composition) -> Result<(), ProtoError> {
    let Composition { id, name, body } = composition;

    validate_identifier(id, "composition.id")?;
    validate_label(name, "composition.name")?;

    match body {
        CompositionKind::Static { pages } => {
            if pages.is_empty() {
                return Err(ProtoError::InvalidField {
                    field: "composition.pages",
                    reason: "static composition must contain at least 1 page",
                });
            }
            if pages.len() > MAX_STATIC_PAGES {
                return Err(ProtoError::InvalidField {
                    field: "composition.pages",
                    reason: "static composition exceeds maximum supported page count",
                });
            }
            let mut seen_page_ids = BTreeSet::new();
            for page in pages {
                page.validate_structure()?;
                if !seen_page_ids.insert(page.id.as_str()) {
                    return Err(ProtoError::InvalidField {
                        field: "composition.pages",
                        reason: "duplicate page id within composition",
                    });
                }
            }
        }
        CompositionKind::Timed { timeline } => validate_timeline_static(timeline)?,
    }
    Ok(())
}

pub(crate) fn validate_timeline_static(timeline: &Timeline) -> Result<(), ProtoError> {
    let Timeline {
        width,
        height,
        background,
        frame_rate,
        duration,
        tracks,
    } = timeline;
    validate_canvas_dimensions(*width, *height, "timeline.dimensions")?;
    background.validate()?;
    frame_rate
        .validate()
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    if *duration <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: "timeline.duration",
            reason: "timeline duration must be strictly positive",
        });
    }
    if tracks.len() > MAX_AUDIO_TRACKS {
        return Err(ProtoError::InvalidField {
            field: "timeline.tracks",
            reason: "timed composition exceeds maximum supported track count",
        });
    }
    let mut seen_track_ids = BTreeSet::new();
    let mut seen_clip_ids = BTreeSet::new();
    for track in tracks {
        if track.clips.len() > MAX_AUDIO_CLIPS_PER_TRACK {
            return Err(ProtoError::InvalidField {
                field: "timeline.tracks",
                reason: "track exceeds maximum supported clip count",
            });
        }
        track.validate_structure()?;
        if !seen_track_ids.insert(track.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "timeline.tracks",
                reason: "duplicate track id within timeline",
            });
        }
        for clip in &track.clips {
            let clip_range = clip.timeline_range()?;
            if clip_range.end > *duration {
                return Err(ProtoError::InvalidField {
                    field: "timeline.tracks",
                    reason: "clip end exceeds timeline duration",
                });
            }
            if !seen_clip_ids.insert(clip.id.as_str()) {
                return Err(ProtoError::InvalidField {
                    field: "timeline.tracks",
                    reason: "duplicate clip id across tracks in timeline",
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_deliverable_static(deliverable: &Deliverable) -> Result<(), ProtoError> {
    let Deliverable {
        id,
        name,
        composition_id,
        format,
        width,
        height,
        copy_docs,
    } = deliverable;

    validate_identifier(id, "deliverable.id")?;
    validate_label(name, "deliverable.name")?;
    validate_identifier(composition_id, "deliverable.composition_id")?;
    match format {
        ExportFormat::Png
        | ExportFormat::Jpg
        | ExportFormat::Webp
        | ExportFormat::Pdf
        | ExportFormat::Mp4 => {}
    }
    if *width == 0 || *height == 0 {
        return Err(ProtoError::InvalidField {
            field: "deliverable.dimensions",
            reason: "width and height must be greater than zero",
        });
    }
    if *width > MAX_CANVAS_DIMENSION || *height > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field: "deliverable.dimensions",
            reason: "dimensions exceed maximum supported canvas size",
        });
    }
    if copy_docs.len() > MAX_COPY_DOCS_PER_DELIVERABLE {
        return Err(ProtoError::InvalidField {
            field: "deliverable.copy_docs",
            reason: "deliverable exceeds maximum attached copy docs",
        });
    }
    let mut seen_ids = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    for doc in copy_docs {
        doc.validate()?;
        if !seen_ids.insert(doc.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "deliverable.copy_docs",
                reason: "duplicate copy doc id within deliverable",
            });
        }
        if !seen_paths.insert(doc.path.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "deliverable.copy_docs",
                reason: "duplicate copy doc path within deliverable",
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_layer_static(layer: &Layer) -> Result<(), ProtoError> {
    let Layer {
        id,
        name,
        visible,
        locked,
        opacity,
        transform,
        content,
    } = layer;

    let _ = (visible, locked);
    validate_identifier(id, "layer.id")?;
    validate_label(name, "layer.name")?;
    if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
        return Err(ProtoError::InvalidField {
            field: "layer.opacity",
            reason: "opacity must be finite and within [0.0, 1.0]",
        });
    }
    transform.validate()?;
    validate_layer_content_static(content)?;
    Ok(())
}

pub(crate) fn validate_layer_content_static(content: &LayerKind) -> Result<(), ProtoError> {
    match content {
        LayerKind::Image { media_id } => {
            validate_identifier(media_id, "layer.content.media_id")?;
        }
        LayerKind::Text {
            text,
            language,
            style,
        } => {
            if text.len() > MAX_TEXT_LAYER_BYTES {
                return Err(ProtoError::Doc(DocError::TextTooLong {
                    actual: text.len(),
                    max: MAX_TEXT_LAYER_BYTES,
                }));
            }
            if text.contains('\0') {
                return Err(ProtoError::InvalidField {
                    field: "layer.content.text",
                    reason: "text layer content cannot contain NUL bytes",
                });
            }
            validate_bcp47_language_tag(language)?;
            style.validate()?;
        }
        LayerKind::Shape(shape) => {
            shape.validate()?;
        }
    }
    Ok(())
}

fn validate_corner_radius_proto(radius: f32, field: &'static str) -> Result<(), ProtoError> {
    if !radius.is_finite() || radius < 0.0 || radius > 0.5 * MAX_SHAPE_DIMENSION {
        return Err(ProtoError::InvalidField {
            field,
            reason: "corner_radius must be finite, non-negative, and within bounds",
        });
    }
    Ok(())
}

pub(crate) fn validate_audio_track_static(track: &AudioTrack) -> Result<(), ProtoError> {
    let AudioTrack {
        id,
        name,
        gain,
        muted,
        clips,
    } = track;
    let _ = muted;
    validate_identifier(id, "audio_track.id")?;
    validate_label(name, "audio_track.name")?;
    validate_gain_proto(*gain, "audio_track.gain")?;
    if clips.len() > MAX_AUDIO_CLIPS_PER_TRACK {
        return Err(ProtoError::InvalidField {
            field: "audio_track.clips",
            reason: "audio track exceeds maximum allowed clip count",
        });
    }
    let mut seen_ids = BTreeSet::new();
    let mut ranges: Vec<TimeRange> = Vec::with_capacity(clips.len());
    for clip in clips {
        let range = validate_audio_clip_static(clip)?;
        if !seen_ids.insert(clip.id.as_str()) {
            return Err(ProtoError::InvalidField {
                field: "audio_track.clips",
                reason: "duplicate clip id within audio track",
            });
        }
        for prev in &ranges {
            if prev.intersects(range) {
                return Err(ProtoError::InvalidField {
                    field: "audio_track.clips",
                    reason: "clips on the same audio track must not overlap",
                });
            }
        }
        ranges.push(range);
    }
    Ok(())
}

fn validate_opacity_proto(opacity: f32, field: &'static str) -> Result<(), ProtoError> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(ProtoError::InvalidField {
            field,
            reason: "opacity must be finite and within [0.0, 1.0]",
        });
    }
    Ok(())
}

fn validate_gain_proto(gain: f32, field: &'static str) -> Result<(), ProtoError> {
    if !gain.is_finite() || !(0.0..=MAX_AUDIO_GAIN).contains(&gain) {
        return Err(ProtoError::InvalidField {
            field,
            reason: "audio gain must be finite and within [0.0, MAX_AUDIO_GAIN]",
        });
    }
    Ok(())
}

fn validate_non_negative_ticks(ticks: Ticks, field: &'static str) -> Result<(), ProtoError> {
    if ticks < Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field,
            reason: "tick value cannot be negative",
        });
    }
    Ok(())
}

fn validate_positive_ticks(ticks: Ticks, field: &'static str) -> Result<(), ProtoError> {
    if ticks <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field,
            reason: "tick duration must be strictly positive",
        });
    }
    Ok(())
}

fn validate_positive_rational_proto(
    rational: Rational,
    field: &'static str,
) -> Result<(), ProtoError> {
    if !rational.is_positive() {
        return Err(ProtoError::InvalidField {
            field,
            reason: "rational rate must be strictly positive",
        });
    }
    Ok(())
}

fn validate_optional_dimension(value: u32, field: &'static str) -> Result<(), ProtoError> {
    if value == 0 || value > MAX_CANVAS_DIMENSION {
        return Err(ProtoError::InvalidField {
            field,
            reason: "dimension must be within 1..=MAX_CANVAS_DIMENSION",
        });
    }
    Ok(())
}

pub(crate) fn validate_positive_nonnegative_range(
    range: TimeRange,
    field: &'static str,
) -> Result<Ticks, ProtoError> {
    if range.start < Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field,
            reason: "time range start cannot be negative",
        });
    }
    if range.is_empty() {
        return Err(ProtoError::InvalidField {
            field,
            reason: "time range must have strictly positive duration",
        });
    }
    let duration = range
        .duration()
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    if duration <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field,
            reason: "time range must have strictly positive duration",
        });
    }
    Ok(duration)
}

pub(crate) fn validate_clip_bounds_static(
    timeline_in: Ticks,
    duration: Ticks,
    source_in: Ticks,
    prefix: &'static str,
) -> Result<TimeRange, ProtoError> {
    if timeline_in < Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: prefix,
            reason: "clip timeline_in cannot be negative",
        });
    }
    if duration <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: prefix,
            reason: "clip duration must be strictly positive",
        });
    }
    if source_in < Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: prefix,
            reason: "clip source_in cannot be negative",
        });
    }
    TimeRange::from_start_duration(timeline_in, duration)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))
}

pub(crate) fn validate_clip_static(clip: &Clip) -> Result<TimeRange, ProtoError> {
    let Clip {
        id,
        name,
        media_id,
        timeline_in,
        duration,
        source_in,
        playback_rate,
        opacity,
        transform,
    } = clip;

    validate_identifier(id, "clip.id")?;
    validate_label(name, "clip.name")?;
    validate_identifier(media_id, "clip.media_id")?;
    let range = validate_clip_bounds_static(*timeline_in, *duration, *source_in, "clip")?;
    if !playback_rate.is_positive() {
        return Err(ProtoError::InvalidField {
            field: "clip.playback_rate",
            reason: "clip playback_rate must be strictly positive",
        });
    }
    if !opacity.is_finite() || !(0.0..=1.0).contains(opacity) {
        return Err(ProtoError::InvalidField {
            field: "clip.opacity",
            reason: "opacity must be finite and within [0.0, 1.0]",
        });
    }
    transform.validate()?;
    let scaled_dur = duration
        .checked_mul_rational(*playback_rate)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    if scaled_dur <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: "clip.duration",
            reason: "clip source span must be strictly positive",
        });
    }
    let _ = source_in
        .checked_add(scaled_dur)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    Ok(range)
}

pub(crate) fn validate_audio_clip_static(clip: &AudioClip) -> Result<TimeRange, ProtoError> {
    let AudioClip {
        id,
        name,
        media_id,
        timeline_in,
        duration,
        source_in,
        playback_rate,
        gain,
        muted,
    } = clip;

    let _ = muted;
    validate_identifier(id, "audio_clip.id")?;
    validate_label(name, "audio_clip.name")?;
    validate_identifier(media_id, "audio_clip.media_id")?;
    let range = validate_clip_bounds_static(*timeline_in, *duration, *source_in, "audio_clip")?;
    if !playback_rate.is_positive() {
        return Err(ProtoError::InvalidField {
            field: "audio_clip.playback_rate",
            reason: "audio clip playback_rate must be strictly positive",
        });
    }
    if !gain.is_finite() || !(0.0..=MAX_AUDIO_GAIN).contains(gain) {
        return Err(ProtoError::InvalidField {
            field: "audio_clip.gain",
            reason: "audio gain must be finite and within [0.0, MAX_AUDIO_GAIN]",
        });
    }
    let scaled_dur = duration
        .checked_mul_rational(*playback_rate)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    if scaled_dur <= Ticks::ZERO {
        return Err(ProtoError::InvalidField {
            field: "audio_clip.duration",
            reason: "audio clip source span must be strictly positive",
        });
    }
    let _ = source_in
        .checked_add(scaled_dur)
        .map_err(|err| ProtoError::Doc(DocError::Time(err)))?;
    Ok(range)
}
