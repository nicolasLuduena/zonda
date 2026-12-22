use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_acp::{
    ActiveWorkspaceContext, AgentEvent, AgentProfileKind, ChatThread, ChatThreadPreferences,
    ChatThreadSummary, ExternalMcpServer, FallbackPermissionPolicy, PermissionRequest,
    PromptCapabilities, RedactedExternalMcpServer, RenderFrameTarget, SessionConfigState,
    UnreadableChat,
};
use zonda_doc::{
    ExportFormat, FontUsage, MissingMedia, Project, ShaderParamValue, SmartMedia, TranscriptAsset,
    TranscriptDocument,
};
use zonda_engine::SnapshotMetadata;
use zonda_media::{ConsolidateEntry, ExportJobProgress, RelinkOutcome};
use zonda_plugin::{
    CopyGuideEvaluation, LoadedPlugin, PluginRegistry, PluginWarning, ResolvedBrandKit,
    ResolvedCaptionStyle, ResolvedCopyGuide, ResolvedCopyTemplate, ResolvedMediaTool,
    ResolvedPlatformPreset, ResolvedShaderEffect, ResolvedSkill, ShaderFilterTarget,
    SkillStateScope,
};
use zonda_proto::{
    AudioSynthRequest, AudioSynthResult, DocumentDiff, ImageGenRequest, InpaintEditRequest,
    MatteApplyMode, MatteForegroundHint, MatteSegmentRequest, SnapshotId, Transaction,
    TranscriptCutMode, TranscriptCutSpan, TurnDiffSummary, TurnSnapshotLink, VideoGenRequest,
    VideoGenResult,
};
use zonda_time::{Ticks, TimeRange};

use crate::media_job::MediaJobRecord;
use crate::secrets::SecretMetadata;

/// Health probe response returned by `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthResponse {
    pub status: String,
    pub pid: u32,
    pub protocol_version: u32,
}

/// Error body returned for rejected HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorResponse {
    pub error: String,
}

/// Shutdown acknowledgement returned by `POST /v1/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownResponse {
    pub status: String,
}

/// Request payload for `POST /v1/projects/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectNewRequest {
    pub name: String,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
    #[serde(default)]
    pub projects_dir: Option<String>,
}

/// Request payload for `POST /v1/projects/open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOpenRequest {
    pub path: String,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload carrying a target Project directory path (snapshot / undo / redo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDirRequest {
    pub project_dir: String,
}

/// Request payload for `POST /v1/projects/tx`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxDispatchRequest {
    pub project_dir: String,
    pub transaction: Transaction,
}

/// Response returned by `POST /v1/projects/new` and `POST /v1/projects/open`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectInfoResponse {
    pub project_dir: String,
    pub title: String,
    pub revision: u64,
    pub project: Project,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_media: Vec<MissingMedia>,
}

/// Full-state snapshot response returned by `GET/POST /v1/projects/snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSnapshot {
    pub project_dir: String,
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub project: Project,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub copy_docs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_media: Vec<MissingMedia>,
}

/// Response returned by `POST /v1/projects/tx`, `POST /v1/projects/undo`, and `POST /v1/projects/redo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxResponse {
    pub project_dir: String,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

/// Request payload for `POST /v1/plugins/reload`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginReloadRequest {
    #[serde(default)]
    pub project_dir: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/plugins/presets/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyPlatformPresetRequest {
    pub project_dir: String,
    pub composition_id: String,
    pub preset_id: String,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/plugins/brand-kits/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyBrandKitRequest {
    pub project_dir: String,
    pub brand_kit_id: String,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/plugins/caption-styles/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCaptionStyleRequest {
    pub project_dir: String,
    pub composition_id: String,
    pub track_id: String,
    pub preset_id: String,
    #[serde(default)]
    pub clip_ids: Option<Vec<String>>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

fn default_overwrite_existing() -> bool {
    true
}

/// Request payload for `POST /v1/plugins/social-copy/instantiate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstantiateCopyTemplateRequest {
    pub project_dir: String,
    pub deliverable_id: String,
    pub template_id: String,
    #[serde(default)]
    pub copy_doc_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_overwrite_existing")]
    pub overwrite_existing: bool,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/plugins/social-copy/evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluateCopyGuideRequest {
    #[serde(default)]
    pub project_dir: Option<String>,
    #[serde(default)]
    pub deliverable_id: Option<String>,
    #[serde(default)]
    pub copy_doc_id: Option<String>,
    #[serde(default)]
    pub copy_doc_path: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub platform_id: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/plugins/social-copy/evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluateCopyGuideResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_doc_path: Option<String>,
    pub evaluations: Vec<CopyGuideEvaluation>,
}

/// Response returned by `GET /v1/plugins` and `POST /v1/plugins/reload`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsResponse {
    pub plugins: Vec<LoadedPlugin>,
    pub platform_presets: Vec<ResolvedPlatformPreset>,
    #[serde(default)]
    pub brand_kits: Vec<ResolvedBrandKit>,
    #[serde(default)]
    pub media_tools: Vec<ResolvedMediaTool>,
    #[serde(default)]
    pub skills: Vec<ResolvedSkill>,
    #[serde(default)]
    pub copy_guides: Vec<ResolvedCopyGuide>,
    #[serde(default)]
    pub copy_templates: Vec<ResolvedCopyTemplate>,
    #[serde(default)]
    pub caption_styles: Vec<ResolvedCaptionStyle>,
    #[serde(default)]
    pub shader_effects: Vec<ResolvedShaderEffect>,
    pub warnings: Vec<PluginWarning>,
}

impl From<&PluginRegistry> for PluginsResponse {
    fn from(registry: &PluginRegistry) -> Self {
        Self {
            plugins: registry.plugins().into_iter().cloned().collect(),
            platform_presets: registry.platform_presets().into_iter().cloned().collect(),
            brand_kits: registry.brand_kits().into_iter().cloned().collect(),
            media_tools: registry.media_tools().into_iter().cloned().collect(),
            skills: registry.skills().into_iter().cloned().collect(),
            copy_guides: registry.copy_guides().into_iter().cloned().collect(),
            copy_templates: registry.copy_templates().into_iter().cloned().collect(),
            caption_styles: registry.caption_styles().into_iter().cloned().collect(),
            shader_effects: registry.shader_effects().into_iter().cloned().collect(),
            warnings: registry.warnings().to_vec(),
        }
    }
}

/// Request payload for `POST /v1/plugins/shaders/apply-filter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyShaderFilterRequest {
    pub project_dir: String,
    pub shader_id: String,
    pub target: ShaderFilterTarget,
    #[serde(default)]
    pub binding_id: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, ShaderParamValue>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/plugins/shaders/apply-transition`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyClipTransitionRequest {
    pub project_dir: String,
    pub shader_id: String,
    pub composition_id: String,
    pub from_track_id: String,
    pub from_clip_id: String,
    pub to_track_id: String,
    pub to_clip_id: String,
    #[serde(default)]
    pub transition_id: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, ShaderParamValue>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Response returned by `GET /v1/skills` and `POST /v1/skills/reload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsResponse {
    pub skills: Vec<ResolvedSkill>,
    pub warnings: Vec<PluginWarning>,
}

impl SkillsResponse {
    pub fn from_registry(
        registry: &PluginRegistry,
        active_only: bool,
        locale: Option<&str>,
    ) -> Self {
        let iter = if active_only {
            registry.active_skills()
        } else {
            registry.skills()
        };
        let skills = iter
            .into_iter()
            .map(|resolved| match locale {
                Some(tag) => resolved.with_locale(tag),
                None => resolved.clone(),
            })
            .collect();
        Self {
            skills,
            warnings: registry.warnings().to_vec(),
        }
    }
}

/// Request payload for `POST /v1/skills/toggle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillToggleRequest {
    pub skill_id: String,
    pub enabled: bool,
    #[serde(default)]
    pub scope: SkillStateScope,
    #[serde(default)]
    pub project_dir: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/skills/toggle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillToggleResponse {
    pub skill: ResolvedSkill,
    pub scope: SkillStateScope,
    pub skills: Vec<ResolvedSkill>,
    pub warnings: Vec<PluginWarning>,
}

/// Request payload for `POST /v1/plugins/tools/transcribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscribeMediaRequest {
    pub project_dir: String,
    pub composition_id: String,
    #[serde(default)]
    pub media_id: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    pub language: String,
    #[serde(default)]
    pub tool_id: Option<String>,
    #[serde(default)]
    pub model_path: Option<String>,
    #[serde(default)]
    pub transcript_id: Option<String>,
    #[serde(default)]
    pub track_id: Option<String>,
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/plugins/tools/transcribe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscribeMediaResponse {
    pub project_dir: String,
    pub transcript: TranscriptAsset,
    pub track_id: String,
    pub clip_count: usize,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

/// WebSocket message streamed from `zondad` to authenticated subscribers (ADR-0002).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsServerMessage {
    Hello {
        protocol_version: u32,
        subscribed_project: Option<String>,
    },
    Diff {
        project_dir: String,
        base_revision: u64,
        revision: u64,
        diff: DocumentDiff,
    },
    ResyncRequired {
        project_dir: String,
        latest_revision: u64,
    },
    AgentEvent {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        sequence: u64,
        event: AgentEvent,
    },
    /// The agent of a running turn asks whether it may run a tool and waits for
    /// `POST /v1/chats/permission`. The question is void once the turn ends.
    PermissionRequest {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        request: PermissionRequest,
    },
    /// The agent changed its session configuration options or active mode.
    ChatSessionConfigUpdated {
        project_dir: String,
        thread_id: String,
        session_config: SessionConfigState,
        preferences: ChatThreadPreferences,
        prompt_capabilities: PromptCapabilities,
    },
    ExportJobEvent {
        project_dir: String,
        sequence: u64,
        job: ExportJobRecord,
    },
    MediaJobEvent {
        project_dir: String,
        sequence: u64,
        job: MediaJobRecord,
    },
    /// Requests connected UI clients to switch their active Project to `project_dir`.
    SwitchProjectRequested {
        project_dir: String,
    },
    /// Notifies connected clients that the `ProjectRegistry` (`projects.json`) changed.
    ProjectsListUpdated,
    /// Notifies connected clients that a completed mutating AI turn recorded its Turn Receipt
    /// (`TurnSnapshotLink` + deterministic `TurnDiffSummary`) in `.zonda/chats/`.
    TurnReceiptUpdated {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        snapshot_link: TurnSnapshotLink,
        diff_summary: Box<TurnDiffSummary>,
    },
}

/// Wire mirror for [`WsServerMessage`] deserialization so empty variants (`ProjectsListUpdated {}`)
/// enforce `deny_unknown_fields` strictly even under serde's internally-tagged enum representation.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WsServerMessageWire {
    Hello {
        protocol_version: u32,
        subscribed_project: Option<String>,
    },
    Diff {
        project_dir: String,
        base_revision: u64,
        revision: u64,
        diff: DocumentDiff,
    },
    ResyncRequired {
        project_dir: String,
        latest_revision: u64,
    },
    AgentEvent {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        sequence: u64,
        event: AgentEvent,
    },
    PermissionRequest {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        request: PermissionRequest,
    },
    ChatSessionConfigUpdated {
        project_dir: String,
        thread_id: String,
        session_config: SessionConfigState,
        preferences: ChatThreadPreferences,
        prompt_capabilities: PromptCapabilities,
    },
    ExportJobEvent {
        project_dir: String,
        sequence: u64,
        job: ExportJobRecord,
    },
    MediaJobEvent {
        project_dir: String,
        sequence: u64,
        job: MediaJobRecord,
    },
    SwitchProjectRequested {
        project_dir: String,
    },
    ProjectsListUpdated {},
    TurnReceiptUpdated {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        snapshot_link: TurnSnapshotLink,
        diff_summary: Box<TurnDiffSummary>,
    },
}

impl<'de> Deserialize<'de> for WsServerMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match WsServerMessageWire::deserialize(deserializer)? {
            WsServerMessageWire::Hello {
                protocol_version,
                subscribed_project,
            } => Ok(Self::Hello {
                protocol_version,
                subscribed_project,
            }),
            WsServerMessageWire::Diff {
                project_dir,
                base_revision,
                revision,
                diff,
            } => Ok(Self::Diff {
                project_dir,
                base_revision,
                revision,
                diff,
            }),
            WsServerMessageWire::ResyncRequired {
                project_dir,
                latest_revision,
            } => Ok(Self::ResyncRequired {
                project_dir,
                latest_revision,
            }),
            WsServerMessageWire::AgentEvent {
                project_dir,
                thread_id,
                turn_id,
                sequence,
                event,
            } => Ok(Self::AgentEvent {
                project_dir,
                thread_id,
                turn_id,
                sequence,
                event,
            }),
            WsServerMessageWire::PermissionRequest {
                project_dir,
                thread_id,
                turn_id,
                request,
            } => Ok(Self::PermissionRequest {
                project_dir,
                thread_id,
                turn_id,
                request,
            }),
            WsServerMessageWire::ChatSessionConfigUpdated {
                project_dir,
                thread_id,
                session_config,
                preferences,
                prompt_capabilities,
            } => Ok(Self::ChatSessionConfigUpdated {
                project_dir,
                thread_id,
                session_config,
                preferences,
                prompt_capabilities,
            }),
            WsServerMessageWire::ExportJobEvent {
                project_dir,
                sequence,
                job,
            } => Ok(Self::ExportJobEvent {
                project_dir,
                sequence,
                job,
            }),
            WsServerMessageWire::MediaJobEvent {
                project_dir,
                sequence,
                job,
            } => Ok(Self::MediaJobEvent {
                project_dir,
                sequence,
                job,
            }),
            WsServerMessageWire::SwitchProjectRequested { project_dir } => {
                Ok(Self::SwitchProjectRequested { project_dir })
            }
            WsServerMessageWire::ProjectsListUpdated {} => Ok(Self::ProjectsListUpdated),
            WsServerMessageWire::TurnReceiptUpdated {
                project_dir,
                thread_id,
                turn_id,
                snapshot_link,
                diff_summary,
            } => Ok(Self::TurnReceiptUpdated {
                project_dir,
                thread_id,
                turn_id,
                snapshot_link,
                diff_summary,
            }),
        }
    }
}

/// Tracked state of a single Export Job coordinated by `zondad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJobRecord {
    pub job_id: String,
    pub project_dir: String,
    pub deliverable_id: String,
    pub deliverable_name: String,
    pub composition_id: String,
    pub format: ExportFormat,
    pub progress: ExportJobProgress,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_paths: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Request payload for `POST /v1/exports/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportStartRequest {
    pub project_dir: String,
    pub deliverable_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
}

/// Request payload identifying a tracked Export Job (`get`, `cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJobRefRequest {
    pub project_dir: String,
    pub job_id: String,
}

/// Response returned by `POST /v1/exports/start` and `POST /v1/exports/get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJobResponse {
    pub project_dir: String,
    pub job: ExportJobRecord,
}

/// Response returned by `POST /v1/exports/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJobListResponse {
    pub project_dir: String,
    pub jobs: Vec<ExportJobRecord>,
}

/// Response returned by `POST /v1/exports/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportCancelResponse {
    pub project_dir: String,
    pub job_id: String,
    pub cancelled: bool,
    pub job: ExportJobRecord,
}

/// Request payload for `POST /v1/chats/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatStartRequest {
    pub project_dir: String,
    pub profile: AgentProfileKind,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

/// Request payload identifying a chat thread within a Project (`get`, `cancel`, `close`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadRefRequest {
    pub project_dir: String,
    pub thread_id: String,
}

/// Input reference to one attachment sent with `POST /v1/chats/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChatAttachmentInput {
    /// Absolute or relative path to a regular file on this machine.
    LocalFile { path: String },
    /// Project-scoped Smart Media asset identifier.
    ProjectSmartMedia { asset_id: String },
    /// Project-scoped Markdown Copy Doc identifier.
    ProjectCopyDoc { doc_id: String },
}

/// Request payload for `POST /v1/chats/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPromptRequest {
    pub project_dir: String,
    pub thread_id: String,
    pub prompt: String,
    #[serde(default)]
    pub attachments: Vec<ChatAttachmentInput>,
    #[serde(default)]
    pub profile: Option<AgentProfileKind>,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_context: Option<ActiveWorkspaceContext>,
}

/// Request payload for `POST /v1/chats/agent-status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatAgentStatusRequest {
    pub project_dir: String,
    pub profile: AgentProfileKind,
    /// Launch this program instead of the profile's default, as `chats/start` allows.
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

/// Whether an agent can be reached right now, as found by launching it and completing the
/// same handshake a prompt would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAgentState {
    /// The agent launched and answered the handshake.
    Ready,
    /// The program that launches the agent is neither installed by Zonda nor on `PATH`.
    NotInstalled,
    /// The agent is installed but did not complete the handshake; see `detail`.
    Failed,
    /// Installing the agent needs npm, which is not on this machine's `PATH`.
    NpmMissing,
    /// The install was attempted and did not succeed; see `detail`.
    InstallFailed,
}

/// Request payload for `POST /v1/chats/agent-install`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatAgentInstallRequest {
    pub project_dir: String,
    pub profile: AgentProfileKind,
}

/// Response returned by `POST /v1/chats/agent-status` and `POST /v1/chats/agent-install`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatAgentStatusResponse {
    pub project_dir: String,
    pub profile: AgentProfileKind,
    pub state: ChatAgentState,
    /// The program Zonda launches for this agent (for example `claude-agent-acp`).
    pub program: String,
    /// The npm release (`name@version`) Zonda would install to reach this agent. Present when
    /// the agent is missing and Zonda knows how to install it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// Why the agent is not ready, when `state` is `failed` or `install_failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Session configuration options advertised by the agent during `session/new`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_config: Option<SessionConfigState>,
    /// Prompt content capabilities advertised by the agent during `initialize`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_capabilities: Option<PromptCapabilities>,
}

/// Request payload for `POST /v1/chats/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSetConfigRequest {
    pub project_dir: String,
    pub thread_id: String,
    #[serde(default)]
    pub config_id: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub fallback_permission_policy: Option<FallbackPermissionPolicy>,
    #[serde(default)]
    pub profile: Option<AgentProfileKind>,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

/// Response returned by `POST /v1/chats/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSetConfigResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub session_config: SessionConfigState,
    pub preferences: ChatThreadPreferences,
    pub prompt_capabilities: PromptCapabilities,
}

/// Request payload for `POST /v1/chats/permission`: the person's answer to a
/// [`WsServerMessage::PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPermissionAnswerRequest {
    pub project_dir: String,
    pub thread_id: String,
    pub request_id: String,
    /// One of the option ids the request offered. Absent to leave the question unanswered,
    /// which the agent is told as "cancelled".
    #[serde(default)]
    pub option_id: Option<String>,
}

/// Response returned by `POST /v1/chats/permission`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPermissionAnswerResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub request_id: String,
    /// False when the question was no longer open: already answered, or its turn has ended.
    pub answered: bool,
}

/// Response returned by `POST /v1/chats/start` and `POST /v1/chats/get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadResponse {
    pub project_dir: String,
    pub thread: ChatThread,
    /// While a turn runs, the sequence of the last `AgentEvent` that `thread` already contains
    /// (0 before the first): a client goes on with the events after it. `None` when nothing runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_sequence: Option<u64>,
}

/// Response returned by `POST /v1/chats/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadListResponse {
    pub project_dir: String,
    pub threads: Vec<ChatThreadSummary>,
    /// Chat files that could not be read. They stay on disk as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<UnreadableChat>,
    /// How many unreadable files there are besides those in `unreadable`, which has a limit.
    #[serde(default)]
    pub more_unreadable: usize,
}

/// Response returned by `POST /v1/chats/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPromptResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub turn_id: String,
    pub turn_index: u64,
}

/// Response returned by `POST /v1/chats/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCancelResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub cancelled: bool,
}

/// Response returned by `POST /v1/chats/close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCloseResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub closed: bool,
}

/// Request payload for `POST /v1/projects/snapshots/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCreateRequest {
    pub project_dir: String,
    /// Required unless `auto` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Creates an automatic snapshot, which gets a label of its own when `label` is absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
}

/// Request payload for `POST /v1/projects/snapshots/restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRestoreRequest {
    pub project_dir: String,
    pub snapshot_id: String,
}

/// Response returned by `POST /v1/projects/snapshots/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotListResponse {
    pub project_dir: String,
    pub snapshots: Vec<SnapshotMetadata>,
}

/// Response returned by `POST /v1/projects/snapshots/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCreateResponse {
    pub project_dir: String,
    pub snapshot: SnapshotMetadata,
}

/// Request payload for `POST /v1/projects/render-frame`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderFrameHttpRequest {
    pub project_dir: String,
    pub deliverable_id: String,
    pub target: RenderFrameTarget,
    #[serde(default)]
    pub show_safe_zones: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<SnapshotId>,
}

/// Request payload for `POST /v1/chats/turn-diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatTurnDiffRequest {
    pub project_dir: String,
    pub thread_id: String,
    pub turn_id: String,
}

/// Response returned by `POST /v1/chats/turn-diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatTurnDiffResponse {
    pub project_dir: String,
    pub thread_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_link: Option<TurnSnapshotLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<TurnDiffSummary>,
}

/// Request payload for `POST /v1/chats/undo-turn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatUndoTurnRequest {
    pub project_dir: String,
    pub thread_id: String,
    pub turn_id: String,
}

/// Request payload for `POST /v1/projects/media/import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportMediaRequest {
    pub project_dir: String,
    pub source_path: String,
    #[serde(default)]
    pub media_id: Option<String>,
    #[serde(default)]
    pub asset_file_name: Option<String>,
    #[serde(default)]
    pub is_ai_generated: bool,
}

/// Response returned by `POST /v1/projects/media/import`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportMediaResponse {
    pub project_dir: String,
    pub media: SmartMedia,
    pub missing_media: Vec<MissingMedia>,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
    /// Family name a text style uses to select the imported font. Set for fonts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// Whether text in that family is drawn with the imported font. Set for fonts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_usage: Option<FontUsage>,
    /// Media ids of the imported fonts that text used first, at one weight or more, until this one
    /// was imported. Leaves out bundled fonts and characters filled in for another font.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_replaces: Vec<String>,
}

/// Response returned by `POST /v1/projects/media/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaStatusResponse {
    pub project_dir: String,
    pub total_media: usize,
    pub missing_media: Vec<MissingMedia>,
}

/// Request payload for `POST /v1/projects/media/relink`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelinkMediaRequest {
    pub project_dir: String,
    /// Target SmartMedia ID to relink. Required when `candidate_path` is provided;
    /// optional when `search_dir` is provided (when omitted, scans all missing media).
    #[serde(default)]
    pub media_id: Option<String>,
    /// Direct candidate file path for relinking a specific `media_id`.
    #[serde(default)]
    pub candidate_path: Option<String>,
    /// Directory to scan for relocated missing media by exact SHA-256 checksum or filename.
    #[serde(default)]
    pub search_dir: Option<String>,
    /// When `true`, require the candidate file's SHA-256 checksum to match `SmartMedia.sha256`.
    #[serde(default)]
    pub require_checksum_match: bool,
}

/// Response returned by `POST /v1/projects/media/relink`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelinkMediaResponse {
    pub project_dir: String,
    pub relinked: Vec<RelinkOutcome>,
    pub missing_media: Vec<MissingMedia>,
    pub base_revision: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<DocumentDiff>,
}

/// Request payload for `POST /v1/projects/media/consolidate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsolidateMediaRequest {
    pub project_dir: String,
    /// Optional subset of SmartMedia IDs to consolidate; when empty, consolidates all external
    /// `PathReference` assets in the Project.
    #[serde(default)]
    pub media_ids: Vec<String>,
}

/// Response returned by `POST /v1/projects/media/consolidate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsolidateMediaResponse {
    pub project_dir: String,
    pub consolidated: Vec<ConsolidateEntry>,
    pub already_local_count: usize,
    pub base_revision: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<DocumentDiff>,
}

/// Request payload for `POST /v1/projects/transcript/doc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptDocRequest {
    pub project_dir: String,
    pub transcript_id: String,
}

/// Bounded response returned by `POST /v1/projects/transcript/doc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptDocResponse {
    pub project_dir: String,
    pub transcript_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<TranscriptDocument>,
}

/// Request payload for `POST /v1/projects/transcript/cut`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCutRequest {
    pub project_dir: String,
    pub composition_id: String,
    pub transcript_id: String,
    pub mode: TranscriptCutMode,
    pub spans: Vec<TranscriptCutSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_offset: Option<Ticks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Response returned by `POST /v1/projects/transcript/cut`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCutResponse {
    pub project_dir: String,
    pub transcript: TranscriptAsset,
    pub removed_ranges: Vec<TimeRange>,
    pub remaining_word_count: u32,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

/// Response returned by `GET /v1/external-mcp` (all header and env values redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpListResponse {
    pub servers: Vec<RedactedExternalMcpServer>,
}

/// Request payload for `POST /v1/external-mcp/upsert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpUpsertRequest {
    pub server: ExternalMcpServer,
    #[serde(default)]
    pub config_dir: Option<String>,
    #[serde(default)]
    pub preserve_existing_secrets: bool,
}

/// Request payload for `POST /v1/external-mcp/toggle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpToggleRequest {
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/external-mcp/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpDeleteRequest {
    pub name: String,
    #[serde(default)]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/external-mcp/upsert` and `POST /v1/external-mcp/toggle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpServerResponse {
    pub server: RedactedExternalMcpServer,
    pub servers: Vec<RedactedExternalMcpServer>,
}

/// Response returned by `POST /v1/external-mcp/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpDeleteResponse {
    pub deleted: String,
    pub servers: Vec<RedactedExternalMcpServer>,
}

/// Response returned by `GET /v1/secrets` (masked metadata only, never raw secret values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsListResponse {
    pub secrets: Vec<SecretMetadata>,
}

/// Request payload for `POST /v1/secrets/set`. Redacts `value` in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecretRequest {
    pub key: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

impl fmt::Debug for SetSecretRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetSecretRequest")
            .field("key", &self.key)
            .field("value", &"[REDACTED]")
            .field("config_dir", &self.config_dir)
            .finish()
    }
}

/// Response returned by `POST /v1/secrets/set` (masked metadata only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecretResponse {
    pub secret: SecretMetadata,
    pub secrets: Vec<SecretMetadata>,
}

/// Request payload identifying a named user secret (`POST /v1/secrets/check`, `POST /v1/secrets/delete`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretKeyRequest {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/secrets/check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretPresenceResponse {
    pub key: String,
    pub present: bool,
}

/// Response returned by `POST /v1/secrets/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSecretResponse {
    pub key: String,
    pub deleted: bool,
    pub secrets: Vec<SecretMetadata>,
}

/// Request payload for `POST /v1/media-jobs/start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobStartRequest {
    pub project_dir: String,
    pub tool_id: String,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/media-jobs/video-gen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoGenStartRequest {
    pub project_dir: String,
    #[serde(flatten)]
    pub request: VideoGenRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/media-jobs/image-gen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageGenJobStartRequest {
    pub project_dir: String,
    pub request: ImageGenRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Request payload for `POST /v1/media-jobs/inpaint`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InpaintMediaJobRequest {
    pub project_dir: String,
    pub request: InpaintEditRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Request payload identifying a tracked Media Job (`POST /v1/media-jobs/get`, `POST /v1/media-jobs/cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobRefRequest {
    pub project_dir: String,
    pub job_id: String,
}

/// Response returned by `POST /v1/media-jobs/start`, `POST /v1/media-jobs/video-gen`, and `POST /v1/media-jobs/get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobResponse {
    pub project_dir: String,
    pub job: MediaJobRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_result: Option<VideoGenResult>,
}

/// Response returned by `POST /v1/media-jobs/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobListResponse {
    pub project_dir: String,
    pub jobs: Vec<MediaJobRecord>,
}

/// Response returned by `POST /v1/media-jobs/cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobCancelResponse {
    pub project_dir: String,
    pub job_id: String,
    pub cancelled: bool,
    pub job: MediaJobRecord,
}

/// Request payload for `POST /v1/media-jobs/matte-segment`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatteSegmentJobStartRequest {
    pub project_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_hint: Option<MatteForegroundHint>,
    #[serde(default)]
    pub apply_mode: MatteApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

impl MatteSegmentJobStartRequest {
    /// Converts this daemon request into its protocol [`MatteSegmentRequest`].
    pub fn to_proto_request(&self) -> MatteSegmentRequest {
        MatteSegmentRequest {
            asset_id: self.asset_id.clone(),
            composition_id: self.composition_id.clone(),
            page_id: self.page_id.clone(),
            layer_id: self.layer_id.clone(),
            tool_id: self.tool_id.clone(),
            foreground_hint: self.foreground_hint,
            apply_mode: self.apply_mode,
        }
    }
}

/// Request payload for `POST /v1/media-tools/audio-synth`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSynthDaemonRequest {
    pub project_dir: String,
    pub request: AudioSynthRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Response returned by `POST /v1/media-tools/audio-synth`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSynthResponse {
    pub project_dir: String,
    pub result: AudioSynthResult,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}
