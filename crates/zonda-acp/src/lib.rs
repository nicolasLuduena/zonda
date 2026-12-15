#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod bounds;
pub mod client;
pub mod error;
pub mod profile;
pub mod protocol;
pub mod store;

pub use bounds::{
    AcpLimits, ChatParseLimits, DEFAULT_MAX_ACP_JSON_DEPTH, DEFAULT_MAX_ACP_MESSAGE_BYTES,
    DEFAULT_MAX_CHAT_FILE_BYTES, DEFAULT_MAX_CHAT_JSON_DEPTH, DEFAULT_MAX_THREAD_ID_BYTES,
    DEFAULT_MAX_TURNS_PER_THREAD, DEFAULT_SHUTDOWN_GRACE_MS, validate_json_depth,
    validate_no_traversal,
};
pub use client::{AcpSession, PromptTurnHandle};
pub use error::AcpError;
pub use profile::{
    AgentProfile, AgentProfileKind, McpServerConfig, McpTransport, find_mock_acp_binary,
};
pub use protocol::{
    ACP_PROTOCOL_VERSION, AgentEvent, InitializeResult, StopReason, ToolCallStatus, ToolCallStep,
    ToolCallUpdate, TurnStatus,
};
pub use store::{
    CHAT_SCHEMA_VERSION, CHATS_DIR_NAME, ChatStore, ChatThread, ChatThreadSummary, ChatTurn,
    ToolCallRecord, generate_thread_id, validate_thread_id,
};
