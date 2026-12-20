#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod chat;
pub mod client;
pub mod commands;
pub mod context;
pub mod discovery;
pub mod error;
pub mod export;
pub mod mcp;
pub mod mcp_history;
pub mod mcp_media_export;
pub mod mcp_plugins;
pub mod mcp_projects;
pub mod media_tool;
pub mod mirror;
pub mod protocol;
pub mod registry;
pub mod security;
pub mod server;
mod time;
pub(crate) mod tx_commit;

pub use chat::ChatManager;
pub use client::{DaemonClient, WsEventStream, find_zondad_binary};
pub use commands::{
    COMMAND_REGISTRY_SCHEMA_VERSION, CommandArgKind, CommandArgSpec, CommandDescriptor,
    CommandRegistry, CommandRegistryResponse, SearchableProject,
};
pub use context::{
    DEFAULT_PROJECT_LOCALE, PROJECT_LOCALE_EXT_NAMESPACE, assemble_project_session_context,
    resolve_project_locale,
};
pub use discovery::{
    DAEMON_PROTOCOL_VERSION, DISCOVERY_FILE_NAME, DiscoveryInfo, InstanceLock, LOCK_FILE_NAME,
    ensure_runtime_dir_0700, generate_bearer_token, resolve_agents_dir, resolve_config_dir,
    resolve_projects_dir, resolve_runtime_dir,
};
pub use error::DaemonError;
pub use export::{
    ExportJobManager, TimedMp4ExportOutcome, TimedMp4ExportRequest, run_timed_mp4_export,
};
pub use mcp::{DaemonAgentHost, MCP_ENDPOINT_PATH};
pub use media_tool::run_media_tool_subprocess;
pub use mirror::{DocumentMirror, MirrorSyncOutcome, apply_diff_ops};
pub use protocol::{
    ApplyBrandKitRequest, ApplyCaptionStyleRequest, ApplyClipTransitionRequest,
    ApplyPlatformPresetRequest, ApplyShaderFilterRequest, ChatAgentInstallRequest, ChatAgentState,
    ChatAgentStatusRequest, ChatAgentStatusResponse, ChatAttachmentInput, ChatCancelResponse,
    ChatCloseResponse, ChatPermissionAnswerRequest, ChatPermissionAnswerResponse,
    ChatPromptRequest, ChatPromptResponse, ChatSetConfigRequest, ChatSetConfigResponse,
    ChatStartRequest, ChatThreadListResponse, ChatThreadRefRequest, ChatThreadResponse,
    ConsolidateMediaRequest, ConsolidateMediaResponse, ErrorResponse, EvaluateCopyGuideRequest,
    EvaluateCopyGuideResponse, ExportCancelResponse, ExportJobListResponse, ExportJobRecord,
    ExportJobRefRequest, ExportJobResponse, ExportStartRequest, ExternalMcpDeleteRequest,
    ExternalMcpDeleteResponse, ExternalMcpListResponse, ExternalMcpServerResponse,
    ExternalMcpToggleRequest, ExternalMcpUpsertRequest, HealthResponse,
    ImportMediaRequest, ImportMediaResponse, InstantiateCopyTemplateRequest, MediaStatusResponse,
    PluginReloadRequest, PluginsResponse, ProjectDirRequest, ProjectInfoResponse,
    ProjectNewRequest, ProjectOpenRequest, ProjectSnapshot, RelinkMediaRequest,
    RelinkMediaResponse, ShutdownResponse, SkillToggleRequest, SkillToggleResponse, SkillsResponse,
    SnapshotCreateRequest, SnapshotCreateResponse, SnapshotListResponse, SnapshotRestoreRequest,
    TranscribeMediaRequest, TranscribeMediaResponse, TranscriptCutRequest, TranscriptCutResponse,
    TranscriptDocRequest, TranscriptDocResponse, TxDispatchRequest, TxResponse, WsServerMessage,
};
pub use registry::{ProjectRegistry, REGISTRY_FILE_NAME, REGISTRY_SCHEMA_VERSION, RegistryEntry};
pub use security::{RequestAuth, SecurityState, validate_loopback_bind};
pub use server::{DaemonConfig, RunningDaemon, StartOutcome, start_daemon, start_or_converge};
