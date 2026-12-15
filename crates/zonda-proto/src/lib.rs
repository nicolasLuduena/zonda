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

pub use bounds::{
    DEFAULT_MAX_COMMANDS_PER_TX, DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH,
    ProtoParseLimits,
};
pub use command::{
    Command, MAX_TRANSCRIPT_CUT_SPANS, RippleDeleteTarget, Transaction, TranscriptCutMode,
    TranscriptCutSpan,
};
pub use diff::{
    AudioTrackClipsTransition, CompositionDimensions, DiffKind, DiffOp, DocumentDiff,
    PageDimensions, TrackClipsTransition,
};
pub use error::ProtoError;
