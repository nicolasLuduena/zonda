use std::net::SocketAddr;
use std::path::PathBuf;

use zonda_acp::AcpError;
use zonda_doc::DocError;
use zonda_engine::EngineError;
use zonda_media::MediaError;
use zonda_plugin::PluginError;
use zonda_proto::ProtoError;
use zonda_render::RenderError;

/// Structured errors for `zondad` lifecycle, transport, security, registry, and client operations.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error(transparent)]
    Proto(#[from] ProtoError),

    #[error(transparent)]
    Engine(#[from] EngineError),

    #[error(transparent)]
    Plugin(#[from] PluginError),

    #[error(transparent)]
    Media(#[from] MediaError),

    #[error(transparent)]
    Render(#[from] RenderError),

    #[error(transparent)]
    Acp(#[from] AcpError),

    #[error("media tool `{tool_id}` timed out after {timeout_ms} ms")]
    MediaToolTimeout { tool_id: String, timeout_ms: u64 },

    #[error("media tool `{tool_id}` output exceeded maximum limit of {max_bytes} bytes")]
    MediaToolOutputTooLarge { tool_id: String, max_bytes: usize },

    #[error("media tool `{tool_id}` exited with status {exit_code:?}: {stderr}")]
    MediaToolFailed {
        tool_id: String,
        exit_code: Option<i32>,
        stderr: String,
    },

    #[error("invalid media tool request: {reason}")]
    InvalidMediaToolRequest { reason: &'static str },

    #[error("invalid secret store request: {reason}")]
    InvalidSecretRequest { reason: &'static str },

    #[error("missing referenced secret `{reference}`")]
    MissingSecretReference { reference: String },

    #[error("media job `{job_id}` not found")]
    MediaJobNotFound { job_id: String },

    #[error("too many active media jobs (limit {limit})")]
    TooManyActiveMediaJobs { limit: usize },

    #[error("too many concurrent inpaint cache mask decodes in flight (limit {limit})")]
    CacheMaskDecodeBusy { limit: usize },

    #[error("media job was cancelled")]
    MediaJobCancelled,

    #[error("invalid social copy guide request: {reason}")]
    InvalidCopyGuideRequest { reason: &'static str },

    #[error("copy doc `{target}` not found")]
    CopyDocNotFound { target: String },

    #[error("invalid media request: {reason}")]
    InvalidMediaRequest { reason: &'static str },

    #[error("chat thread `{thread_id}` already exists")]
    ChatThreadExists { thread_id: String },

    #[error("invalid chat prompt: {reason}")]
    InvalidChatPrompt { reason: &'static str },

    #[error("invalid export request: {reason}")]
    InvalidExportRequest { reason: &'static str },

    #[error("export job `{job_id}` not found")]
    ExportJobNotFound { job_id: String },

    #[error("too many active export jobs (limit {limit})")]
    TooManyActiveExports { limit: usize },

    #[error("project lifecycle request rejected: {reason}")]
    InvalidProjectLifecycle { reason: String },

    #[error("project `{project_dir}` is currently active and cannot be deleted: {reason}")]
    ProjectInUse { project_dir: String, reason: String },

    #[error("non-loopback bind address rejected: {addr} (zondad binds strictly to 127.0.0.1 or [::1])")]
    NonLoopbackBind { addr: SocketAddr },

    #[error("unable to determine default home directory; pass --runtime-dir / --config-dir / --projects-dir")]
    MissingHomeDir,

    #[error("another zondad instance already holds the lock at {}", lock_path.display())]
    AlreadyRunning { lock_path: PathBuf },

    #[error("failed to acquire zondad instance lock or converge on healthy daemon in {}", runtime_dir.display())]
    StartupTimeout { runtime_dir: PathBuf },

    #[error("could not locate zondad binary (set ZONDA_DAEMON_BIN or install zondad alongside zonda)")]
    DaemonBinaryNotFound,

    #[error("unsupported daemon discovery protocol_version {found} (expected {expected})")]
    UnsupportedProtocolVersion { found: u32, expected: u32 },

    #[error("invalid daemon discovery field `{field}`: {reason}")]
    InvalidDiscovery {
        field: &'static str,
        reason: &'static str,
    },

    #[error("unsupported projects.json schema_version {found} (expected {expected})")]
    UnsupportedRegistryVersion { found: u32, expected: u32 },

    #[error("invalid registry entry field `{field}`: {reason}")]
    InvalidRegistryEntry {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid command descriptor field `{field}`: {reason}")]
    InvalidCommandDescriptor {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid UTF-8 in JSON payload: {source}")]
    InvalidUtf8 { source: std::str::Utf8Error },

    #[error("malformed JSON payload: {source}")]
    MalformedJson { source: serde_json::Error },

    #[error("expected a regular file at {}", path.display())]
    NotAFile { path: PathBuf },

    #[error("request payload exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    PayloadTooLarge { actual: usize, max: usize },

    #[error("cryptographic random generator failed: {reason}")]
    RandomFailure { reason: String },

    #[error("HTTP request failed (status {status}): {message}")]
    HttpStatus { status: u16, message: String },

    #[error("transport error: {reason}")]
    Transport { reason: String },

    #[error("mirror diff application error: {reason}")]
    MirrorApply { reason: String },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
