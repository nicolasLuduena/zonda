use std::path::PathBuf;

use crate::external_mcp::SecretRefKind;

/// Structured errors for `zonda-acp` transport, profile validation, and `.zonda/chats/` persistence.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("invalid agent profile field `{field}`: {reason}")]
    InvalidProfile {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid External MCP Server field `{field}`: {reason}")]
    InvalidExternalMcp {
        field: &'static str,
        reason: String,
    },

    #[error("External MCP Server count ({actual}) exceeds maximum allowed ({max})")]
    TooManyExternalMcpServers { actual: usize, max: usize },

    #[error(
        "External MCP Server `{server_name}` references missing {kind} secret `{key}`"
    )]
    MissingExternalMcpSecret {
        server_name: String,
        kind: SecretRefKind,
        key: String,
    },

    #[error("External MCP Server `{name}` not found")]
    ExternalMcpNotFound { name: String },

    #[error("invalid ACP session context field `{field}`: {reason}")]
    InvalidContext {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid chat thread ID `{thread_id}`: {reason}")]
    InvalidThreadId {
        thread_id: String,
        reason: &'static str,
    },

    #[error("path traversal or symlink escape rejected: {}", path.display())]
    PathTraversal { path: PathBuf },

    #[error("expected a regular file at {}", path.display())]
    NotAFile { path: PathBuf },

    #[error("expected a directory at {}", path.display())]
    NotADirectory { path: PathBuf },

    #[error("chat file exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    FileTooLarge { actual: u64, max: usize },

    #[error("ACP message exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    MessageTooLarge { actual: usize, max: usize },

    #[error("JSON nesting depth exceeds maximum allowed ({max_depth})")]
    NestingTooDeep { max_depth: usize },

    #[error("chat thread turn count ({actual}) exceeds maximum allowed ({max})")]
    TooManyTurns { actual: usize, max: usize },

    #[error("unsupported chat schema_version {found} (expected {expected})")]
    UnsupportedSchemaVersion { found: u32, expected: u32 },

    #[error("chat thread ID mismatch (expected `{expected}`, found `{found}`)")]
    ThreadIdMismatch { expected: String, found: String },

    #[error("chat thread `{thread_id}` not found")]
    ThreadNotFound { thread_id: String },

    #[error("invalid UTF-8 in JSON payload: {source}")]
    InvalidUtf8 { source: std::str::Utf8Error },

    #[error("malformed JSON payload: {source}")]
    MalformedJson { source: serde_json::Error },

    #[error("ACP protocol error: {reason}")]
    Protocol { reason: String },

    #[error("ACP JSON-RPC error ({code}): {message}")]
    RpcError { code: i64, message: String },

    #[error("AgentHost resource not found: {reason}")]
    HostNotFound { reason: String },

    #[error("AgentHost rejected operation: {reason}")]
    HostRejected { reason: String },

    #[error("an ACP prompt turn is already in progress for this session")]
    TurnInProgress,

    #[error("ACP session is closed")]
    SessionClosed,

    #[error("no permission request `{request_id}` is waiting for an answer")]
    UnknownPermissionRequest { request_id: String },

    #[error("permission option `{option_id}` was not offered by the agent")]
    PermissionOptionNotOffered { option_id: String },

    #[error("invalid ACP session config option: {reason}")]
    InvalidConfigOption { reason: String },

    #[error("attachment rejected: {reason}")]
    AttachmentRejected { reason: String },

    #[error("`{}` exited before it was ready: {detail}", program.display())]
    AgentExited { program: PathBuf, detail: String },

    #[error(
        "could not locate zonda-mock-acp binary (set ZONDA_MOCK_ACP_BIN or build zonda-mock-acp)"
    )]
    MockBinaryNotFound,

    #[error("cryptographic random generator failed: {reason}")]
    RandomFailure { reason: String },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
