#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod audio_synth;
mod bounds;
mod command;
mod diff;
mod error;
mod image_gen;
mod inpaint;
mod layout_diagnostics;
mod matte;
mod schema;
mod transcript_delta;
mod turn_diff;
mod video_gen;

pub use audio_synth::{
    AudioSynthRequest, AudioSynthResult, MAX_AUDIO_SYNTH_SPEED, MAX_AUDIO_SYNTH_TEXT_BYTES,
    MAX_AUDIO_SYNTH_VOICE_ID_BYTES, MIN_AUDIO_SYNTH_SPEED,
};

pub use bounds::{
    DEFAULT_MAX_COMMANDS_PER_TX, DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH,
    ProtoParseLimits,
};
pub use command::{
    Command, MAX_RESTORE_TRANSCRIPT_DOCS, MAX_TRANSCRIPT_CUT_SPANS, RippleDeleteTarget,
    ShapeStrokeUpdate, Transaction, TranscriptCutMode, TranscriptCutSpan, VariableBindingUpdate,
};
pub use diff::{
    AudioTrackClipsDelta, AudioTrackClipsTransition, CompositionDimensions, DiffKind, DiffOp,
    DocumentDiff, IndexedAudioClip, IndexedClip, PageDimensions, TimedShapeTransition,
    TrackClipsDelta, TrackClipsTransition, apply_timed_shape_transitions,
};
pub use error::ProtoError;
pub use image_gen::{
    ImageGenPlacement, ImageGenRequest, ImageGenResult, MAX_IMAGE_GEN_ASPECT_RATIO_BYTES,
    MAX_IMAGE_GEN_LAYER_NAME_BYTES, MAX_IMAGE_GEN_NEGATIVE_PROMPT_BYTES,
    MAX_IMAGE_GEN_PROMPT_BYTES, MAX_IMAGE_GEN_REFERENCE_ASSETS,
};
pub use inpaint::{
    InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintEditResult, InpaintMask,
    InpaintMode, MAX_INPAINT_BRUSH_STROKES, MAX_INPAINT_MASK_RECTS, MAX_INPAINT_PROMPT_BYTES,
    MAX_INPAINT_STROKE_POINTS, MAX_INPAINT_TOTAL_BRUSH_POINTS, NormalizedMaskPoint,
    NormalizedMaskRect,
};
pub use layout_diagnostics::{
    CanvasEdge, DEFAULT_COLLISION_OVERLAP_RATIO, DEFAULT_TEXT_SAFE_MARGIN_RATIO, LayoutDiagnostic,
    LayoutDiagnosticReport, LayoutDiagnosticsConfig, MAX_LAYOUT_DIAGNOSTICS, NormalizedZoneRect,
    SafeZoneBounds, SafeZoneKind, evaluate_frame_layout_diagnostics,
    evaluate_frame_layout_diagnostics_with_captions, evaluate_scene_layout_diagnostics,
    evaluate_scene_layout_diagnostics_with_captions,
};
pub use matte::{
    MatteApplyMode, MatteForegroundHint, MatteSegmentRequest, MatteSegmentResult,
};
pub use schema::command_json_schema;
pub use transcript_delta::{
    TranscriptDocDelta, TranscriptWordHunk, apply_audio_track_clips_delta, apply_track_clips_delta,
    apply_transcript_words_delta, collapse_tick_across_removed_ranges,
    expand_tick_across_removed_ranges,
};
pub use turn_diff::{
    EntityDiffIds, MAX_SNAPSHOT_ID_BYTES, SnapshotId, TurnDiffSummary, TurnSnapshotLink,
    compute_turn_diff_summary, validate_snapshot_id,
};
pub use video_gen::{
    MAX_VIDEO_GEN_ASPECT_RATIO_BYTES, MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES,
    MIN_VIDEO_GEN_DURATION_SECS, VideoGenRequest, VideoGenResult, validate_aspect_ratio,
};
