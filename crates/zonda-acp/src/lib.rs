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
pub mod host;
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
pub use host::{
    AgentHost, HostFuture, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_DELIVERABLE, MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RENDER_FRAME, MCP_TOOL_RUN_MEDIA_TOOL, McpToolDescriptor,
    RenderFrameRequest, RenderFrameResult, RenderFrameTarget, TurnSnapshotContext,
    ZONDA_MCP_SERVER_NAME, ZONDA_MCP_TOOL_NAMES, build_zonda_mcp_server_config,
    validate_mcp_server_config, zonda_mcp_tool_descriptors,
};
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
