#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod attachment;
pub mod bounds;
pub mod client;
pub mod context;
pub mod error;
pub mod external_mcp;
pub mod host;
pub mod managed;
pub mod permission;
pub mod profile;
pub mod protocol;
pub mod session_config;
pub mod store;

pub use zonda_proto::{
    InpaintApplyMode, InpaintBrushStroke, InpaintEditRequest, InpaintEditResult, InpaintMask,
    InpaintMode, NormalizedMaskPoint, NormalizedMaskRect,
};

pub use attachment::{
    AttachmentBlockKind, AttachmentSourceKind, ChatAttachmentRecord, PromptContentBlock,
    detect_mime_type, encode_attachment_from_path, encode_text_attachment,
    estimate_file_attachment_wire_bytes, estimate_text_attachment_wire_bytes, path_to_file_uri,
};
pub use bounds::{
    AcpLimits, ChatParseLimits, DEFAULT_MAX_ACP_JSON_DEPTH, DEFAULT_MAX_ACP_MESSAGE_BYTES,
    DEFAULT_MAX_CHAT_FILE_BYTES, DEFAULT_MAX_CHAT_JSON_DEPTH, DEFAULT_MAX_OUTBOUND_PROMPT_BYTES,
    DEFAULT_MAX_THREAD_ID_BYTES, DEFAULT_MAX_TURNS_PER_THREAD, DEFAULT_SHUTDOWN_GRACE_MS,
    MAX_ATTACHMENTS_PER_PROMPT, MAX_AUDIO_ATTACHMENT_BYTES, MAX_CONFIG_CHOICES,
    MAX_CONFIG_DESC_BYTES, MAX_CONFIG_ID_BYTES, MAX_CONFIG_LABEL_BYTES, MAX_CONFIG_OPTIONS,
    MAX_IMAGE_ATTACHMENT_BYTES, MAX_TEXT_ATTACHMENT_BYTES, validate_json_depth,
    validate_no_traversal,
};
pub use client::{AcpSession, PromptTurnHandle};
pub use context::{
    ActiveWorkspaceContext, BrandTokenEntry, ContextSkillSource, DEFAULT_MAX_BRAND_TOKENS,
    DEFAULT_MAX_BRAND_VOICE_BYTES, DEFAULT_MAX_CONTEXT_SKILLS, DEFAULT_MAX_SESSION_CONTEXT_BYTES,
    DEFAULT_MAX_SKILL_BODY_BYTES, DEFAULT_MAX_TOKEN_VALUE_BYTES, InjectedBrandKit,
    InjectedBrandKitInput, InjectedSkill, InjectedSkillInput, MIN_SESSION_CONTEXT_BYTES,
    RenderedSessionContext, SESSION_CONTEXT_PROMPT_ROLE, SESSION_CONTEXT_SCHEMA_VERSION,
    SessionContextInput, SessionContextLimits, validate_bcp47_locale,
};
pub use error::AcpError;
pub use external_mcp::{
    DEFAULT_MAX_EXTERNAL_MCP_FILE_BYTES, DEFAULT_MAX_EXTERNAL_MCP_JSON_DEPTH,
    DEFAULT_MAX_EXTERNAL_MCP_SERVERS, EXTERNAL_MCP_FILE_NAME, EXTERNAL_MCP_SCHEMA_VERSION,
    ExternalMcpLimits, ExternalMcpRegistry, ExternalMcpServer, REDACTED_VALUE,
    RedactedExternalMcpServer, SecretRefKind, load_optional_user_secret_store,
};
pub use zonda_proto::{AudioSynthRequest, AudioSynthResult};
pub use host::{
    AgentHost, ApplyBrandKitHostRequest, ApplyCaptionStyleHostRequest,
    ApplyClipTransitionHostRequest, ApplyPlatformPresetHostRequest, ApplyShaderFilterHostRequest,
    ConsolidateMediaHostRequest, CreateBrandKitHostRequest, CreateProjectHostRequest,
    CreateSnapshotHostRequest, DeleteProjectHostRequest, DescribeCommandsRequest,
    EvaluateCopyGuideHostRequest, ExportStartHostRequest, HostFuture, ImageGenPlacement,
    ImageGenRequest, ImageGenResult, ImportMediaHostRequest, InspectLayoutDiagnosticsRequest,
    InspectLayoutDiagnosticsResult, InstantiateCopyTemplateHostRequest, ListPluginsRequest,
    MCP_TOOL_APPLY_BRAND_KIT, MCP_TOOL_APPLY_CAPTION_STYLE, MCP_TOOL_APPLY_CLIP_TRANSITION,
    MCP_TOOL_APPLY_PLATFORM_PRESET, MCP_TOOL_APPLY_SHADER_FILTER, MCP_TOOL_AUDIO_SYNTH,
    MCP_TOOL_CONSOLIDATE_MEDIA, MCP_TOOL_CREATE_BRAND_KIT, MCP_TOOL_CREATE_PROJECT,
    MCP_TOOL_CREATE_SNAPSHOT, MCP_TOOL_DELETE_PROJECT, MCP_TOOL_DESCRIBE_COMMANDS,
    MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_EVALUATE_COPY_GUIDE, MCP_TOOL_EXPORT_CANCEL,
    MCP_TOOL_EXPORT_START, MCP_TOOL_EXPORT_STATUS, MCP_TOOL_GENERATE_IMAGE, MCP_TOOL_IMPORT_MEDIA,
    MCP_TOOL_INPAINT_EDIT, MCP_TOOL_INSPECT_COPY_DOCS, MCP_TOOL_INSPECT_DELIVERABLE,
    MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_INSTANTIATE_COPY_TEMPLATE, MCP_TOOL_LIST_PLUGINS, MCP_TOOL_LIST_PROJECTS,
    MCP_TOOL_LIST_SNAPSHOTS, MCP_TOOL_MATTE_SEGMENT, MCP_TOOL_MEDIA_JOB_CANCEL,
    MCP_TOOL_MEDIA_JOB_STATUS, MCP_TOOL_MEDIA_STATUS, MCP_TOOL_OPEN_PROJECT, MCP_TOOL_REDO,
    MCP_TOOL_RELINK_MEDIA, MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RENDER_FRAME,
    MCP_TOOL_RESTORE_SNAPSHOT, MCP_TOOL_RUN_MEDIA_TOOL, MCP_TOOL_SWITCH_PROJECT,
    MCP_TOOL_TRANSCRIBE_MEDIA, MCP_TOOL_UNDO, MCP_TOOL_VIDEO_GEN, McpToolDescriptor,
    OpenProjectHostRequest, RelinkMediaHostRequest, RenderFrameRequest, RenderFrameResult,
    RenderFrameTarget, RestoreSnapshotHostRequest, SwitchProjectHostRequest,
    TranscribeMediaHostRequest, TurnSnapshotContext, ZONDA_MCP_SERVER_NAME, ZONDA_MCP_TOOL_NAMES,
    build_zonda_mcp_server_config, validate_mcp_server_config, zonda_mcp_tool_descriptors,
};
pub use zonda_proto::{
    CanvasEdge, LayoutDiagnostic, LayoutDiagnosticReport, MAX_LAYOUT_DIAGNOSTICS,
    MAX_VIDEO_GEN_ASPECT_RATIO_BYTES, MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES,
    MIN_VIDEO_GEN_DURATION_SECS, MatteApplyMode, MatteForegroundHint, MatteSegmentRequest,
    MatteSegmentResult, NormalizedZoneRect, SafeZoneBounds, SafeZoneKind, VideoGenRequest,
    VideoGenResult,
};
pub use managed::{
    AGENT_INSTALL_TIMEOUT, AgentInstallError, ManagedAgentPackage, install_managed_agent,
    managed_agent_package, managed_agent_program,
};
pub use permission::{
    MAX_PENDING_PERMISSIONS, MAX_PERMISSION_OPTIONS, PermissionDecision, PermissionOption,
    PermissionOptionKind, PermissionRequest, TurnItem,
};
pub use profile::{
    AgentProfile, AgentProfileKind, McpServerConfig, McpTransport, find_mock_acp_binary,
    find_program_on_path,
};
pub use protocol::{
    ACP_PROTOCOL_VERSION, AgentEvent, InitializeResult, PromptCapabilities, StopReason,
    ToolCallStatus, ToolCallStep, ToolCallUpdate, TurnStatus,
};
pub use session_config::{
    FallbackPermissionPolicy, LEGACY_MODE_CONFIG_ID, LEGACY_MODEL_CONFIG_ID, SessionConfigCategory,
    SessionConfigChoice, SessionConfigMechanism, SessionConfigOption, SessionConfigState,
};
pub use store::{
    CHAT_SCHEMA_VERSION, CHATS_DIR_NAME, ChatStore, ChatThread, ChatThreadPreferences,
    ChatThreadScan, ChatThreadSummary, ChatTurn, ToolCallRecord, UnreadableChat,
    generate_thread_id, validate_thread_id,
};
pub use zonda_proto::{EntityDiffIds, SnapshotId, TurnDiffSummary, TurnSnapshotLink};
