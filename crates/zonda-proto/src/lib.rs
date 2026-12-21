#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod bounds;
mod command;
mod diff;
mod error;
mod layout_diagnostics;
mod schema;
mod transcript_delta;

pub use bounds::{
    DEFAULT_MAX_COMMANDS_PER_TX, DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH,
    ProtoParseLimits,
};
pub use command::{
    Command, MAX_RESTORE_TRANSCRIPT_DOCS, MAX_TRANSCRIPT_CUT_SPANS, RippleDeleteTarget,
    Transaction, TranscriptCutMode, TranscriptCutSpan,
};
pub use diff::{
    AudioTrackClipsDelta, AudioTrackClipsTransition, CompositionDimensions, DiffKind, DiffOp,
    DocumentDiff, IndexedAudioClip, IndexedClip, PageDimensions, TrackClipsDelta,
    TrackClipsTransition,
};
pub use error::ProtoError;
pub use layout_diagnostics::{
    CanvasEdge, DEFAULT_COLLISION_OVERLAP_RATIO, DEFAULT_TEXT_SAFE_MARGIN_RATIO, LayoutDiagnostic,
    LayoutDiagnosticReport, LayoutDiagnosticsConfig, MAX_LAYOUT_DIAGNOSTICS, NormalizedZoneRect,
    SafeZoneBounds, SafeZoneKind, evaluate_frame_layout_diagnostics,
    evaluate_frame_layout_diagnostics_with_captions, evaluate_scene_layout_diagnostics,
    evaluate_scene_layout_diagnostics_with_captions,
};
pub use schema::command_json_schema;
pub use transcript_delta::{
    TranscriptDocDelta, TranscriptWordHunk, apply_audio_track_clips_delta, apply_track_clips_delta,
    apply_transcript_words_delta, collapse_tick_across_removed_ranges,
    expand_tick_across_removed_ranges,
};
