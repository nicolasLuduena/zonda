#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod bus;
mod error;
mod history;
mod lock;
mod snapshots;
mod store;
mod timeline;
mod transcript_cut;

pub use bus::CommandBus;
pub use error::EngineError;
pub use history::{
    HISTORY_SCHEMA_VERSION, HistoryEntry, MAX_HISTORY_ENTRIES, UNDO_HISTORY_FILE_NAME,
};
pub use lock::{PROJECT_LOCK_FILE_NAME, ProjectLock};
pub use snapshots::{
    HISTORY_DB_FILE_NAME, LoadedSnapshot, MAX_SNAPSHOT_LABEL_BYTES, MAX_SNAPSHOTS,
    SNAPSHOT_DB_SCHEMA_VERSION, SnapshotKind, SnapshotMetadata, SnapshotStore,
};
pub use store::ProjectEngine;
pub use transcript_cut::{CompiledTranscriptCutPlan, compile_transcript_cut_plan};
