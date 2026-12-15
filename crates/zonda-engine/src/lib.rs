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
mod store;

pub use bus::CommandBus;
pub use error::EngineError;
pub use history::{
    HISTORY_SCHEMA_VERSION, HistoryEntry, MAX_HISTORY_ENTRIES, UNDO_HISTORY_FILE_NAME,
};
pub use store::ProjectEngine;
