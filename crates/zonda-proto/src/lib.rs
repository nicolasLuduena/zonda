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
pub use command::{Command, Transaction};
pub use diff::{CompositionDimensions, DiffKind, DiffOp, DocumentDiff, PageDimensions};
pub use error::ProtoError;
