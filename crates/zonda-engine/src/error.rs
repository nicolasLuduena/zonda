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

    #[error("clip `{clip_id}` overlaps existing clip `{conflicting_clip_id}` on track `{track_id}`")]
    ClipOverlap {
        track_id: String,
        clip_id: String,
        conflicting_clip_id: String,
    },

    #[error("clip `{clip_id}` cannot move to incompatible track `{target_track_id}`")]
    IncompatibleTrackKind {
        clip_id: String,
        target_track_id: String,
    },

    #[error("clip `{clip_id}` source interval exceeds valid media bounds: {reason}")]
    SourceBoundsOutOfRange {
        clip_id: String,
        reason: &'static str,
    },

    #[error("invalid timeline edit: {reason}")]
    InvalidTimelineEdit { reason: &'static str },

    #[error("transcript word index {index} is out of bounds for transcript with {word_count} words")]
    WordIndexOutOfRange { index: u32, word_count: u32 },

    #[error("invalid transcript cut: {reason}")]
    InvalidTranscriptCut { reason: &'static str },

    #[error("nothing to undo")]
    NothingToUndo,

    #[error("nothing to redo")]
    NothingToRedo,

    /// The step comes from a version of Zonda that allowed what is now an error.
    #[error(
        "`{label}` cannot be undone or redone, because the Project would not be valid: {source}. This step and those behind it are no longer in the history; restore a snapshot to go back further"
    )]
    UnusableHistoryStep {
        label: String,
        source: Box<EngineError>,
    },

    #[error(
        "the Project was changed by another program while this edit was made; nothing was written, try again"
    )]
    ProjectChangedOnDisk,

    #[error("another program has been editing the Project for too long; nothing was written")]
    ProjectBusy,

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
