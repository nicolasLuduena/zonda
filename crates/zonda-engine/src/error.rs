use zonda_doc::{DocError, VariableType};
use zonda_proto::ProtoError;

/// Structured errors returned by `zonda-engine` Command Bus, Transactions, and persisted Undo/Redo.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error(transparent)]
    Proto(#[from] ProtoError),

    #[error("{kind} `{id}` was not found")]
    NotFound { kind: &'static str, id: String },

    #[error("{kind} `{id}` already exists")]
    DuplicateId { kind: &'static str, id: String },

    #[error("variable `{variable_id}` has type `{actual}` (expected `{expected}`)")]
    VariableTypeMismatch {
        variable_id: String,
        expected: VariableType,
        actual: VariableType,
    },

    #[error("layer index {index} is out of bounds for length {len}")]
    IndexOutOfBounds { index: usize, len: usize },

    #[error("layer `{layer_id}` is locked and cannot be modified")]
    LayerLocked { layer_id: String },

    #[error("nothing to undo")]
    NothingToUndo,

    #[error("nothing to redo")]
    NothingToRedo,

    #[error("document revision counter overflowed u64")]
    RevisionOverflow,

    #[error("unsupported undo history schema_version {found} (expected {expected})")]
    UnsupportedHistoryVersion { found: u32, expected: u32 },

    #[error("corrupt or out-of-sync undo history: {reason}")]
    CorruptHistory { reason: &'static str },

    #[error("invalid UTF-8 in undo history: {source}")]
    InvalidHistoryUtf8 { source: std::str::Utf8Error },

    #[error("malformed undo history JSON: {source}")]
    MalformedHistoryJson { source: serde_json::Error },

    #[error("snapshot `{snapshot_id}` was not found")]
    SnapshotNotFound { snapshot_id: String },

    #[error("unsupported snapshot history.db schema_version {found} (expected {expected})")]
    UnsupportedSnapshotDbVersion { found: u32, expected: u32 },

    #[error("corrupt snapshot data: {reason}")]
    CorruptSnapshot { reason: &'static str },

    #[error("snapshot database error: {source}")]
    SnapshotDb { source: rusqlite::Error },
}
