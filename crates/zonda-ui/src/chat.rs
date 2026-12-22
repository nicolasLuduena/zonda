use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, validate_no_traversal, verify_existing_child_within_root,
};
use zonda_media::WakeupCallback;
use zonda_proto::{TurnDiffSummary, TurnSnapshotLink};
use zonda_render::decode_png_bytes;

const CACHE_DIR_NAME: &str = "cache";
const MAX_PREVIEWS_PER_STEP: usize = 8;
const MAX_PREVIEW_PNG_BYTES: usize = 16 * 1024 * 1024;
const MAX_PREVIEW_DIMENSION: u32 = 8_192;
const MAX_PREVIEW_PIXELS: u64 = 33_554_432;
const MAX_THUMB_WIDTH: u32 = 360;
const MAX_THUMB_HEIGHT: u32 = 240;
const MAX_FORMATTED_PAYLOAD_BYTES: usize = 4_096;
const MAX_STEPS_PER_TURN: usize = 512;
const MAX_KEY_PART_BYTES: usize = 64;
/// Most permission questions kept waiting at once, across all threads.
const MAX_PENDING_PERMISSIONS: usize = 64;
/// Maximum number of attachments that can be staged on one outbound prompt.
pub const MAX_ATTACHMENTS: usize = 12;

static THREAD_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Allocates a path-safe `chat-<16 hex>` thread identifier without extra dependencies.
fn allocate_thread_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u64, |duration| duration.as_nanos() as u64);
    let counter = THREAD_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    let mut value = nanos
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ pid.rotate_left(17);
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^= value >> 31;
    format!("chat-{value:016x}")
}

/// Overlays persisted thread preferences onto matching advertised config choices, when offered.
fn overlay_thread_preferences_on_config(
    config: &mut ChatSessionConfigState,
    preferences: &ChatThreadPreferences,
) {
    fn apply(
        config: &mut ChatSessionConfigState,
        category: ChatSessionConfigCategory,
        preferred: Option<&str>,
    ) {
        let Some(preferred) = preferred.filter(|value| !value.is_empty()) else {
            return;
        };
        let Some(option) = config
            .options
            .iter_mut()
            .find(|option| option.category == category)
        else {
            return;
        };
        if option
            .options
            .iter()
            .any(|choice| choice.value == preferred)
        {
            option.current_value = preferred.to_string();
        }
    }
    apply(
        config,
        ChatSessionConfigCategory::Model,
        preferences.model_id.as_deref(),
    );
    apply(
        config,
        ChatSessionConfigCategory::ThoughtLevel,
        preferences.effort_id.as_deref(),
    );
    apply(
        config,
        ChatSessionConfigCategory::Mode,
        preferences.mode_id.as_deref(),
    );
}

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const PNG_IHDR_TAG: [u8; 4] = *b"IHDR";
const PNG_MIN_HEADER_BYTES: usize = 24;

/// Supported external ACP agent harness profiles selectable from the ACP Chat Pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatAgentProfile {
    ClaudeCode,
    GeminiCli,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Mock,
}

impl ChatAgentProfile {
    pub const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::GeminiCli,
        Self::Codex,
        Self::OpenCode,
        Self::Mock,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::GeminiCli => "gemini-cli",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Mock => "mock",
        }
    }

    pub fn from_cli_arg(raw: &str) -> Option<Self> {
        match raw.trim() {
            "claude-code" => Some(Self::ClaudeCode),
            "gemini-cli" => Some(Self::GeminiCli),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            "mock" => Some(Self::Mock),
            _ => None,
        }
    }

    pub fn label_key(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "chat-agent-claude-code",
            Self::GeminiCli => "chat-agent-gemini-cli",
            Self::Codex => "chat-agent-codex",
            Self::OpenCode => "chat-agent-opencode",
            Self::Mock => "chat-agent-mock",
        }
    }
}

/// Prompt content capabilities advertised by the selected chat agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPromptCapabilities {
    #[serde(default)]
    pub image: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub embedded_context: bool,
}

/// Semantic category of a chat session configuration option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSessionConfigCategory {
    Model,
    ThoughtLevel,
    Mode,
    Other,
}

/// Which mechanism updates a chat session configuration option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatSessionConfigMechanism {
    ConfigOption,
    LegacyModel,
    LegacyMode,
}

/// One selectable value offered by a [`ChatSessionConfigOption`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSessionConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// One bounded session configuration option reported by a chat agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSessionConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: ChatSessionConfigCategory,
    pub mechanism: ChatSessionConfigMechanism,
    pub current_value: String,
    #[serde(default)]
    pub options: Vec<ChatSessionConfigChoice>,
}

/// Snapshot of all session configuration options reported by a chat agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSessionConfigState {
    #[serde(default)]
    pub options: Vec<ChatSessionConfigOption>,
}

impl ChatSessionConfigState {
    /// Returns the active model option, if the agent exposes one.
    pub fn model_option(&self) -> Option<&ChatSessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == ChatSessionConfigCategory::Model)
    }

    /// Returns the active reasoning/thought-level effort option, if present.
    pub fn effort_option(&self) -> Option<&ChatSessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == ChatSessionConfigCategory::ThoughtLevel)
    }

    /// Returns the active mode option, if the agent exposes one.
    pub fn mode_option(&self) -> Option<&ChatSessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == ChatSessionConfigCategory::Mode)
    }

    /// Looks up an option by its config ID.
    pub fn find_option(&self, config_id: &str) -> Option<&ChatSessionConfigOption> {
        self.options.iter().find(|option| option.id == config_id)
    }
}

/// What Zonda does when an agent asks for permission and no explicit answer exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatFallbackPermissionPolicy {
    #[default]
    Ask,
    AutoApprove,
}

impl<'de> Deserialize<'de> for ChatFallbackPermissionPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Fail closed: any missing, malformed, or future policy value means "ask the person".
        let value = Value::deserialize(deserializer).unwrap_or(Value::Null);
        Ok(match value.as_str() {
            Some("auto_approve") => Self::AutoApprove,
            _ => Self::Ask,
        })
    }
}

impl ChatFallbackPermissionPolicy {
    /// Stable wire/value identifier for this policy.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoApprove => "auto_approve",
        }
    }
}

/// Persisted per-thread composer preferences for model, effort, mode, and fallback permissions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(default)]
    pub fallback_permission_policy: ChatFallbackPermissionPolicy,
}

impl ChatThreadPreferences {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// Where a chat attachment originated inside Zonda.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAttachmentSourceKind {
    LocalFile,
    ProjectSmartMedia,
    ProjectCopyDoc,
}

/// Which chat prompt content block was produced for an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAttachmentBlockKind {
    Image,
    Audio,
    Resource,
    ResourceLink,
}

/// Persisted metadata for one attachment sent with a chat turn. Never contains base64 data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachmentRecord {
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub source_kind: ChatAttachmentSourceKind,
    pub block_kind: ChatAttachmentBlockKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
}

/// An attachment staged in the chat composer, before the prompt is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedChatAttachment {
    LocalFile { path: PathBuf, name: String },
    ProjectSmartMedia {
        asset_id: String,
        name: String,
        kind_label: String,
    },
    ProjectCopyDoc {
        doc_id: String,
        title: String,
        path: String,
    },
}

impl StagedChatAttachment {
    /// Human-readable name shown on the composer attachment chip.
    pub fn display_name(&self) -> &str {
        match self {
            Self::LocalFile { name, .. } => name.as_str(),
            Self::ProjectSmartMedia { name, .. } => name.as_str(),
            Self::ProjectCopyDoc { title, path, .. } => {
                if title.trim().is_empty() {
                    path.as_str()
                } else {
                    title.as_str()
                }
            }
        }
    }

    /// Stable non-localized kind tag for grouping and element keys.
    pub fn kind_tag(&self) -> &str {
        match self {
            Self::LocalFile { .. } => "file",
            Self::ProjectSmartMedia { kind_label, .. } => {
                if kind_label.trim().is_empty() {
                    "smart-media"
                } else {
                    kind_label.as_str()
                }
            }
            Self::ProjectCopyDoc { .. } => "copy-doc",
        }
    }
}

/// A project-owned asset offered in the composer's attach picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectAttachableAsset {
    SmartMedia {
        asset_id: String,
        name: String,
        kind_label: String,
    },
    CopyDoc {
        doc_id: String,
        title: String,
        path: String,
    },
}

impl ProjectAttachableAsset {
    /// Converts this project asset into a staged composer attachment.
    pub fn into_staged(self) -> StagedChatAttachment {
        match self {
            Self::SmartMedia {
                asset_id,
                name,
                kind_label,
            } => StagedChatAttachment::ProjectSmartMedia {
                asset_id,
                name,
                kind_label,
            },
            Self::CopyDoc {
                doc_id,
                title,
                path,
            } => StagedChatAttachment::ProjectCopyDoc {
                doc_id,
                title,
                path,
            },
        }
    }
}

fn same_staged_attachment(a: &StagedChatAttachment, b: &StagedChatAttachment) -> bool {
    match (a, b) {
        (StagedChatAttachment::LocalFile { path: left, .. }, StagedChatAttachment::LocalFile { path: right, .. }) => left == right,
        (
            StagedChatAttachment::ProjectSmartMedia { asset_id: left, .. },
            StagedChatAttachment::ProjectSmartMedia { asset_id: right, .. },
        ) => left == right,
        (
            StagedChatAttachment::ProjectCopyDoc { doc_id: left, .. },
            StagedChatAttachment::ProjectCopyDoc { doc_id: right, .. },
        ) => left == right,
        _ => false,
    }
}

/// Whether an agent can be reached, as last found by launching it and completing the same
/// handshake a prompt would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAgentStatus {
    /// A check is in flight.
    Checking,
    /// The agent launched and answered.
    Ready,
    /// The program Zonda launches for this agent was not found. `package` is the npm release
    /// Zonda can install to provide it, when it knows one.
    NotInstalled {
        program: String,
        package: Option<String>,
    },
    /// The agent is installed but did not start; `reason` is what it reported.
    Failed { reason: String },
    /// Zonda is downloading the agent into its own folder.
    Installing,
    /// Installing needs npm, which is not on this machine.
    NpmMissing,
    /// The install was attempted and did not succeed; `reason` is why.
    InstallFailed { reason: String },
}

impl ChatAgentStatus {
    /// Fluent key of the one-word status shown beside the agent choice.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Checking => "chat-agent-status-checking",
            Self::Ready => "chat-agent-status-ready",
            Self::NotInstalled { .. } => "chat-agent-status-not-installed",
            Self::Failed { .. } => "chat-agent-status-failed",
            Self::Installing => "chat-agent-status-installing",
            Self::NpmMissing => "chat-agent-status-npm-missing",
            Self::InstallFailed { .. } => "chat-agent-status-install-failed",
        }
    }

    /// Stable element-key fragment for this state.
    pub fn as_key_str(&self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Ready => "ready",
            Self::NotInstalled { .. } => "not-installed",
            Self::Failed { .. } => "failed",
            Self::Installing => "installing",
            Self::NpmMissing => "npm-missing",
            Self::InstallFailed { .. } => "install-failed",
        }
    }

    /// Whether Zonda can offer to install the agent from this state.
    pub fn offers_install(&self) -> bool {
        match self {
            Self::NotInstalled { package, .. } => package.is_some(),
            Self::NpmMissing | Self::InstallFailed { .. } => true,
            Self::Checking | Self::Ready | Self::Failed { .. } | Self::Installing => false,
        }
    }
}

/// What choosing a permission option means, as the agent declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl ChatPermissionOptionKind {
    /// Fluent key of the button label for this kind of answer.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::AllowOnce => "chat-permission-allow-once",
            Self::AllowAlways => "chat-permission-allow-always",
            Self::RejectOnce => "chat-permission-reject-once",
            Self::RejectAlways => "chat-permission-reject-always",
        }
    }

    pub fn is_allow(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    /// Whether the answer also covers later requests. What exactly it covers is the agent's
    /// to say, so its own wording is the tooltip of such an option.
    pub fn is_standing(&self) -> bool {
        matches!(self, Self::AllowAlways | Self::RejectAlways)
    }

    /// Fluent key of the sentence saying what this kind of answer does.
    pub fn tooltip_key(&self) -> &'static str {
        match self {
            Self::AllowOnce => "chat-permission-allow-once-tooltip",
            Self::AllowAlways => "chat-permission-allow-always-tooltip",
            Self::RejectOnce => "chat-permission-reject-once-tooltip",
            Self::RejectAlways => "chat-permission-reject-always-tooltip",
        }
    }
}

/// One answer an agent offers to its own permission question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPermissionOption {
    pub option_id: String,
    /// The agent's own wording, shown only when two options share a kind.
    pub name: String,
    pub kind: ChatPermissionOptionKind,
}

/// An agent asking whether it may run a tool, as streamed by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPermissionRequest {
    pub request_id: String,
    pub tool_call_id: String,
    /// What the agent wants to do, in its own words, when it said.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    pub options: Vec<ChatPermissionOption>,
}

impl ChatPermissionRequest {
    /// The option to draw as the primary action: the first "allow once", unless the agent
    /// listed a refusal before any approval. Order is how an agent says which answer it
    /// would open on, and a request it opens on "no" gets no highlighted "yes".
    pub fn primary_option_index(&self) -> Option<usize> {
        let leads_with_allow = self.options.first().is_some_and(|first| first.kind.is_allow());
        if !leads_with_allow {
            return None;
        }
        self.options
            .iter()
            .position(|option| option.kind == ChatPermissionOptionKind::AllowOnce)
    }

    /// Whether `option` is labelled with the agent's wording instead of Zonda's: only when
    /// another option of the same kind would otherwise carry the same label.
    pub fn uses_agent_wording(&self, option: &ChatPermissionOption) -> bool {
        !option.name.is_empty()
            && self
                .options
                .iter()
                .filter(|other| other.kind == option.kind)
                .count()
                > 1
    }
}

/// A permission question waiting for the person, and the turn it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPermissionPrompt {
    pub thread_id: String,
    pub turn_id: String,
    pub request: ChatPermissionRequest,
}

/// Lifecycle state of an agent tool-call step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl ChatToolCallStatus {
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Pending => "chat-step-status-pending",
            Self::InProgress => "chat-step-status-in-progress",
            Self::Completed => "chat-step-status-completed",
            Self::Failed => "chat-step-status-failed",
            Self::Cancelled => "chat-step-status-cancelled",
        }
    }
}

/// Terminal stop reason reported when an ACP prompt turn completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatStopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    Refusal,
    Error,
}

/// Lifecycle state of a persisted or streaming chat turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatTurnStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

impl ChatTurnStatus {
    pub fn as_key_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Running => "chat-turn-status-running",
            Self::Completed => "chat-turn-status-completed",
            Self::Cancelled => "chat-turn-status-cancelled",
            Self::Failed => "chat-turn-status-failed",
        }
    }
}

/// Initial structured tool-call step streamed from the daemon WebSocket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatToolCallStep {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub status: ChatToolCallStatus,
    #[serde(default)]
    pub raw_input: Option<Value>,
}

/// Incremental update to a previously reported tool-call step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatToolCallUpdate {
    pub tool_call_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<ChatToolCallStatus>,
    #[serde(default)]
    pub raw_output: Option<Value>,
}

/// Ordered event emitted during an ACP prompt turn over the daemon WebSocket stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChatAgentEvent {
    MessageChunk { text: String },
    ThoughtChunk { text: String },
    ToolCall(ChatToolCallStep),
    ToolCallUpdate(ChatToolCallUpdate),
    ConfigOptionsUpdated { config: ChatSessionConfigState },
    CurrentModeUpdated { mode_id: String },
    TurnCompleted { stop_reason: ChatStopReason },
    TurnFailed { error: String },
}

/// Persisted or streaming record of a tool-call step within a [`ChatTurn`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatToolCallRecord {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub status: ChatToolCallStatus,
    #[serde(default)]
    pub raw_input: Option<Value>,
    #[serde(default)]
    pub raw_output: Option<Value>,
    /// How many bytes of the turn's `assistant_text` came before this step was first reported.
    /// `None` in threads saved by v0.3.0 and earlier, which did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_offset: Option<u64>,
}

/// Persisted or streaming record of one prompt/response turn inside a [`ChatThread`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatTurn {
    pub turn_id: String,
    pub turn_index: u64,
    pub prompt: String,
    pub assistant_text: String,
    #[serde(default)]
    pub thought_text: Option<String>,
    #[serde(default)]
    pub steps: Vec<ChatToolCallRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachmentRecord>,
    pub status: ChatTurnStatus,
    #[serde(default)]
    pub stop_reason: Option<ChatStopReason>,
    #[serde(default)]
    pub error: Option<String>,
    pub started_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_link: Option<TurnSnapshotLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<TurnDiffSummary>,
}

/// One entry of a [`ChatTurn`] as it reads from top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTurnItem<'a> {
    /// Assistant text written between two steps, or before the first or after the last one.
    Text(&'a str),
    /// Index into [`ChatTurn::steps`].
    Step(usize),
}

impl ChatTurn {
    /// The turn's steps with the assistant text that came between them, in order. Blank text is
    /// left out. A turn without recorded offsets lists its steps first, then all of its text.
    ///
    /// Offsets come from a file anyone can edit, so one that runs backwards, past the end or
    /// into the middle of a character is moved to the nearest place that makes sense.
    pub fn ordered_items(&self) -> Vec<ChatTurnItem<'_>> {
        let text = self.assistant_text.as_str();
        let mut items = Vec::with_capacity(self.steps.len().saturating_add(1));
        let segment = |range: Range<usize>| {
            text.get(range)
                .filter(|segment| !segment.trim().is_empty())
                .map(ChatTurnItem::Text)
        };
        let mut from = 0usize;
        for (step_idx, step) in self.steps.iter().enumerate() {
            let offset = usize::try_from(step.text_offset.unwrap_or(0)).unwrap_or(usize::MAX);
            let at = text.floor_char_boundary(offset).max(from);
            items.extend(segment(from..at));
            items.push(ChatTurnItem::Step(step_idx));
            from = at;
        }
        items.extend(segment(from..text.len()));
        items
    }
}

/// Persisted project-scoped ACP chat thread stored under `<project>/.zonda/chats/<id>.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThread {
    pub schema_version: u32,
    pub id: String,
    pub project_dir: String,
    pub profile: ChatAgentProfile,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "ChatThreadPreferences::is_default")]
    pub preferences: ChatThreadPreferences,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub turns: Vec<ChatTurn>,
}

/// Lightweight summary returned when listing persisted threads under `.zonda/chats/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatThreadSummary {
    pub id: String,
    pub profile: ChatAgentProfile,
    #[serde(default)]
    pub title: Option<String>,
    pub turn_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

/// A chat file the daemon could not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreadableChat {
    pub id: String,
    pub reason: String,
}

/// The chats of a project as the daemon lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatListing {
    pub threads: Vec<ChatThreadSummary>,
    pub unreadable: Vec<UnreadableChat>,
    /// How many unreadable chats there are besides those in `unreadable`.
    pub more_unreadable: usize,
}

/// A thread as the daemon has it. While a turn runs, `live_sequence` is the sequence of the last
/// stream event that `thread` already contains.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatThreadSnapshot {
    pub thread: ChatThread,
    pub live_sequence: Option<u64>,
}

/// Active localized Skill badge rendered in the ACP Chat Pane header strip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSkillBadge {
    pub id: String,
    pub name: String,
    pub source: String,
}

/// Extracted metadata for an inline `render_frame` visual QA PNG capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderFramePreviewRef {
    pub relative_path: Option<String>,
    pub output_path: Option<String>,
    pub deliverable_id: Option<String>,
    pub composition_id: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub mime_type: Option<String>,
    pub sha256: Option<String>,
}

impl RenderFramePreviewRef {
    /// Returns the preferred lookup key string (`relative_path` when present, else `output_path`).
    pub fn path_key(&self) -> Option<&str> {
        self.relative_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.output_path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
    }
}

/// Validation or decoding error when loading an inline `render_frame` visual QA PNG preview.
#[derive(Debug, Error)]
pub enum ChatPreviewError {
    #[error("document/path validation error: {0}")]
    Doc(#[from] DocError),

    #[error("I/O error at `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid preview path: {reason}")]
    InvalidPath { reason: &'static str },

    #[error("preview path `{path}` escapes project `.zonda/cache/` directory")]
    OutsideCache { path: PathBuf },

    #[error("preview file `{path}` is not a regular PNG file")]
    NotAPngFile { path: PathBuf },

    #[error("preview PNG dimensions {width}x{height} exceed safe decode limits")]
    DimensionsOutOfBounds { width: u32, height: u32 },

    #[error("preview PNG decode error: {reason}")]
    Decode { reason: String },
}

/// Extracts bounded `render_frame` visual QA PNG preview references from a tool-call `raw_output`.
///
/// Supports:
/// - `{ "renders": [ { ... }, ... ] }` (multi-render MCP wrapper)
/// - `{ "structuredContent": { ... } }` (raw MCP tool result)
/// - flat single `render_frame` result object
pub fn extract_render_frame_previews(raw_output: &Value) -> Vec<RenderFramePreviewRef> {
    let mut out = Vec::new();
    let Some(obj) = raw_output.as_object() else {
        return out;
    };

    if let Some(renders) = obj.get("renders").and_then(Value::as_array) {
        for item in renders {
            if out.len() >= MAX_PREVIEWS_PER_STEP {
                break;
            }
            if let Some(preview) = parse_single_preview_object(item) {
                out.push(preview);
            }
        }
        return out;
    }

    if let Some(structured) = obj.get("structuredContent") {
        if let Some(renders) = structured.get("renders").and_then(Value::as_array) {
            for item in renders {
                if out.len() >= MAX_PREVIEWS_PER_STEP {
                    break;
                }
                if let Some(preview) = parse_single_preview_object(item) {
                    out.push(preview);
                }
            }
            return out;
        }
        if let Some(preview) = parse_single_preview_object(structured) {
            out.push(preview);
            return out;
        }
    }

    if let Some(preview) = parse_single_preview_object(raw_output) {
        out.push(preview);
    }
    out
}

fn parse_single_preview_object(val: &Value) -> Option<RenderFramePreviewRef> {
    let obj = val.as_object()?;
    let relative_path = obj
        .get("relative_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let output_path = obj
        .get("output_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if relative_path.is_none() && output_path.is_none() {
        return None;
    }

    let mime_type = obj
        .get("mime_type")
        .or_else(|| obj.get("mimeType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // Filter out non-PNG outputs cleanly; if mime_type is omitted, require `.png` extension.
    if let Some(mime) = mime_type.as_deref() {
        if !mime.eq_ignore_ascii_case("image/png") {
            return None;
        }
    } else {
        let candidate = relative_path
            .as_deref()
            .or(output_path.as_deref())
            .unwrap_or_default();
        let is_png = Path::new(candidate)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
        if !is_png {
            return None;
        }
    }

    let deliverable_id = obj
        .get("deliverable_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let composition_id = obj
        .get("composition_id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let width = obj
        .get("width")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let height = obj
        .get("height")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let sha256 = obj
        .get("sha256")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Some(RenderFramePreviewRef {
        relative_path,
        output_path,
        deliverable_id,
        composition_id,
        width,
        height,
        mime_type,
        sha256,
    })
}

/// Validates and canonicalizes an inline `render_frame` preview path, enforcing strict
/// containment inside `<canonical_project_dir>/.zonda/cache/` (rejecting traversal segments,
/// symlink escapes, paths outside `.zonda/cache/`, directories, and non-`.png` files).
pub fn resolve_safe_preview_path(
    project_dir: &Path,
    preview: &RenderFramePreviewRef,
) -> Result<PathBuf, ChatPreviewError> {
    validate_no_traversal(project_dir)?;
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| ChatPreviewError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(ChatPreviewError::InvalidPath {
            reason: "project directory is not a directory",
        });
    }

    let internals = verify_existing_child_within_root(&canonical_project, INTERNALS_DIR_NAME)?
        .ok_or(ChatPreviewError::InvalidPath {
            reason: "project `.zonda` directory does not exist",
        })?;
    if !internals.is_dir() {
        return Err(ChatPreviewError::InvalidPath {
            reason: "project `.zonda` entry is not a directory",
        });
    }

    let canonical_cache = verify_existing_child_within_root(&internals, CACHE_DIR_NAME)?
        .ok_or(ChatPreviewError::InvalidPath {
            reason: "project `.zonda/cache` directory does not exist",
        })?;
    if !canonical_cache.is_dir() {
        return Err(ChatPreviewError::InvalidPath {
            reason: "project `.zonda/cache` entry is not a directory",
        });
    }

    let candidate_path = if let Some(rel) = preview
        .relative_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if rel.contains('\0') {
            return Err(ChatPreviewError::InvalidPath {
                reason: "relative_path contains NUL byte",
            });
        }
        let rel_path = Path::new(rel);
        if rel_path.is_absolute() {
            return Err(ChatPreviewError::InvalidPath {
                reason: "relative_path must be relative to project root",
            });
        }
        validate_no_traversal(rel_path)?;
        canonical_project.join(rel_path)
    } else if let Some(abs) = preview
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if abs.contains('\0') {
            return Err(ChatPreviewError::InvalidPath {
                reason: "output_path contains NUL byte",
            });
        }
        let abs_path = Path::new(abs);
        if !abs_path.is_absolute() {
            return Err(ChatPreviewError::InvalidPath {
                reason: "output_path must be an absolute path",
            });
        }
        validate_no_traversal(abs_path)?;
        abs_path.to_path_buf()
    } else {
        return Err(ChatPreviewError::InvalidPath {
            reason: "preview is missing both relative_path and output_path",
        });
    };

    if !has_png_extension(&candidate_path) {
        return Err(ChatPreviewError::NotAPngFile {
            path: candidate_path,
        });
    }

    let candidate_meta = fs::symlink_metadata(&candidate_path).map_err(|source| {
        ChatPreviewError::Io {
            path: candidate_path.clone(),
            source,
        }
    })?;
    if candidate_meta.file_type().is_symlink() {
        return Err(ChatPreviewError::InvalidPath {
            reason: "preview path must not be a symlink",
        });
    }
    if !candidate_meta.file_type().is_file() {
        return Err(ChatPreviewError::NotAPngFile {
            path: candidate_path,
        });
    }

    let canonical_file = fs::canonicalize(&candidate_path).map_err(|source| ChatPreviewError::Io {
        path: candidate_path.clone(),
        source,
    })?;

    if !canonical_file.starts_with(&canonical_cache) {
        return Err(ChatPreviewError::OutsideCache {
            path: canonical_file,
        });
    }

    // Reject intra-cache symlinks at any intermediate directory component inside `.zonda/cache/`.
    if let Ok(rel_in_cache) = candidate_path.strip_prefix(&canonical_cache) {
        let mut cur = canonical_cache.clone();
        for comp in rel_in_cache.components() {
            cur.push(comp);
            let meta = fs::symlink_metadata(&cur).map_err(|source| ChatPreviewError::Io {
                path: cur.clone(),
                source,
            })?;
            if meta.file_type().is_symlink() {
                return Err(ChatPreviewError::InvalidPath {
                    reason: "preview path inside cache must not traverse a symlink",
                });
            }
        }
    }

    if !canonical_file.is_file() || !has_png_extension(&canonical_file) {
        return Err(ChatPreviewError::NotAPngFile {
            path: canonical_file,
        });
    }

    Ok(canonical_file)
}

/// Opens a regular file without following symlinks (`O_NOFOLLOW` on Unix), validates `fstat`
/// `is_file()` on the open descriptor, and reads at most `max_bytes` directly from that FD.
pub(crate) fn read_bounded_regular_file_nofollow(
    path: &Path,
    max_bytes: usize,
) -> io::Result<Vec<u8>> {
    use std::io::Read;

    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to open symlink or non-regular file",
            ));
        }
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds max byte bound ({} > {max_bytes})", meta.len()),
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes).min(1024 * 1024));
    let mut limited = file.take((max_bytes as u64).saturating_add(1));
    limited.read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds max byte bound (> {max_bytes})"),
        ));
    }
    Ok(buf)
}

fn has_png_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

/// Inspects the 24-byte PNG signature and IHDR header BEFORE invoking the decoder so crafted
/// dimension-bomb PNGs (e.g., 65535×65535) are rejected before allocating pixel buffers.
pub(crate) fn validate_png_ihdr_bounds(bytes: &[u8]) -> Result<(u32, u32), ChatPreviewError> {
    if bytes.len() < PNG_MIN_HEADER_BYTES {
        return Err(ChatPreviewError::Decode {
            reason: "PNG file is shorter than 24-byte signature + IHDR header".to_string(),
        });
    }
    if bytes.get(0..8) != Some(PNG_SIGNATURE.as_slice()) {
        return Err(ChatPreviewError::Decode {
            reason: "invalid PNG signature".to_string(),
        });
    }
    let ihdr_len = read_be_u32(bytes, 8).ok_or_else(|| ChatPreviewError::Decode {
        reason: "missing IHDR length".to_string(),
    })?;
    if ihdr_len != 13 || bytes.get(12..16) != Some(PNG_IHDR_TAG.as_slice()) {
        return Err(ChatPreviewError::Decode {
            reason: "invalid or missing PNG IHDR chunk".to_string(),
        });
    }
    let width = read_be_u32(bytes, 16).ok_or_else(|| ChatPreviewError::Decode {
        reason: "missing IHDR width".to_string(),
    })?;
    let height = read_be_u32(bytes, 20).ok_or_else(|| ChatPreviewError::Decode {
        reason: "missing IHDR height".to_string(),
    })?;

    let pixel_count = u64::from(width).saturating_mul(u64::from(height));
    if width == 0
        || height == 0
        || width > MAX_PREVIEW_DIMENSION
        || height > MAX_PREVIEW_DIMENSION
        || pixel_count > MAX_PREVIEW_PIXELS
    {
        return Err(ChatPreviewError::DimensionsOutOfBounds { width, height });
    }
    Ok((width, height))
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    let arr: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

/// Content-addressed key for an inline `render_frame` preview image cached in memory.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChatPreviewKey {
    pub project_dir: PathBuf,
    pub path_key: String,
    pub sha256: Option<String>,
}

/// Background job submitted to [`ChatPreviewWorker`] to validate and decode one QA PNG off-thread.
#[derive(Clone, Debug)]
pub struct ChatPreviewJob {
    pub key: ChatPreviewKey,
    pub preview: RenderFramePreviewRef,
}

/// Completed RGBA8 thumbnail produced by [`ChatPreviewWorker`] off the UI render thread.
#[derive(Clone, Debug)]
pub struct ChatPreviewResult {
    pub key: ChatPreviewKey,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub failed: bool,
    pub error: Option<String>,
}

/// Observability counters for [`ChatPreviewWorker`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatPreviewWorkerStats {
    pub submitted_jobs: u64,
    pub completed_jobs: u64,
    pub failed_jobs: u64,
}

struct WorkerShared {
    queue: VecDeque<ChatPreviewJob>,
    shutdown: bool,
    in_flight: usize,
    stats: ChatPreviewWorkerStats,
}

/// Dedicated background worker thread validating, decoding, and downscaling inline `render_frame`
/// visual QA PNGs completely off the 120Hz UI render thread.
pub struct ChatPreviewWorker {
    shared: Arc<(Mutex<WorkerShared>, Condvar)>,
    result_rx: Mutex<mpsc::Receiver<ChatPreviewResult>>,
    join: Option<JoinHandle<()>>,
}

impl ChatPreviewWorker {
    pub fn start(wakeup: WakeupCallback) -> Self {
        let shared = Arc::new((
            Mutex::new(WorkerShared {
                queue: VecDeque::new(),
                shutdown: false,
                in_flight: 0,
                stats: ChatPreviewWorkerStats::default(),
            }),
            Condvar::new(),
        ));
        let (result_tx, result_rx) = mpsc::channel::<ChatPreviewResult>();
        let worker_shared = Arc::clone(&shared);

        let join = thread::Builder::new()
            .name("zonda-chat-preview".to_string())
            .spawn(move || {
                loop {
                    let job = {
                        let (lock, cvar) = &*worker_shared;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        while guard.queue.is_empty() && !guard.shutdown {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                        if guard.shutdown && guard.queue.is_empty() {
                            break;
                        }
                        let next = guard.queue.pop_front();
                        if next.is_some() {
                            guard.in_flight = guard.in_flight.saturating_add(1);
                        }
                        next
                    };

                    let Some(job) = job else {
                        continue;
                    };

                    let result = decode_preview_job(&job);
                    let failed = result.failed;
                    let _ = result_tx.send(result);
                    wakeup();

                    {
                        let (lock, cvar) = &*worker_shared;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        guard.in_flight = guard.in_flight.saturating_sub(1);
                        guard.stats.completed_jobs = guard.stats.completed_jobs.saturating_add(1);
                        if failed {
                            guard.stats.failed_jobs = guard.stats.failed_jobs.saturating_add(1);
                        }
                        if guard.queue.is_empty() && guard.in_flight == 0 {
                            cvar.notify_all();
                        }
                    }
                }
            })
            .ok();

        Self {
            shared,
            result_rx: Mutex::new(result_rx),
            join,
        }
    }

    pub fn submit_jobs(&self, jobs: Vec<ChatPreviewJob>) {
        if jobs.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.stats.submitted_jobs = guard.stats.submitted_jobs.saturating_add(jobs.len() as u64);
        guard.queue.extend(jobs);
        cvar.notify_one();
    }

    pub fn drain_results(&self) -> Vec<ChatPreviewResult> {
        let mut out = Vec::new();
        let guard = match self.result_rx.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        while let Ok(res) = guard.try_recv() {
            out.push(res);
        }
        out
    }

    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        while !guard.queue.is_empty() || guard.in_flight > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = deadline.saturating_duration_since(now);
            guard = match cvar.wait_timeout(guard, wait) {
                Ok((g, _)) => g,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }

    pub fn stats(&self) -> ChatPreviewWorkerStats {
        let (lock, _) = &*self.shared;
        let guard = match lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.stats
    }
}

impl Drop for ChatPreviewWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        {
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.shutdown = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn decode_preview_job(job: &ChatPreviewJob) -> ChatPreviewResult {
    match decode_preview_job_inner(&job.key.project_dir, &job.preview) {
        Ok((width, height, rgba)) => ChatPreviewResult {
            key: job.key.clone(),
            width,
            height,
            rgba,
            failed: false,
            error: None,
        },
        Err(err) => ChatPreviewResult {
            key: job.key.clone(),
            width: 0,
            height: 0,
            rgba: Arc::from([]),
            failed: true,
            error: Some(err.to_string()),
        },
    }
}

fn decode_preview_job_inner(
    project_dir: &Path,
    preview: &RenderFramePreviewRef,
) -> Result<(u32, u32, Arc<[u8]>), ChatPreviewError> {
    let canonical_file = resolve_safe_preview_path(project_dir, preview)?;
    let bytes = read_bounded_regular_file_nofollow(&canonical_file, MAX_PREVIEW_PNG_BYTES)
        .map_err(|source| ChatPreviewError::Io {
            path: canonical_file.clone(),
            source,
        })?;
    let _ = validate_png_ihdr_bounds(&bytes)?;
    let decoded = decode_png_bytes(&bytes).map_err(|err| ChatPreviewError::Decode {
        reason: err.to_string(),
    })?;
    let (width, height, rgba) = downscale_rgba_if_needed(
        decoded.width,
        decoded.height,
        &decoded.pixels,
        MAX_THUMB_WIDTH,
        MAX_THUMB_HEIGHT,
    );
    Ok((width, height, Arc::from(rgba)))
}

fn downscale_rgba_if_needed(
    src_w: u32,
    src_h: u32,
    src_rgba: &[u8],
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    if src_w == 0 || src_h == 0 {
        return (0, 0, Vec::new());
    }
    if src_w <= max_w && src_h <= max_h {
        return (src_w, src_h, src_rgba.to_vec());
    }

    let scale_x = f64::from(max_w) / f64::from(src_w);
    let scale_y = f64::from(max_h) / f64::from(src_h);
    let scale = scale_x.min(scale_y);
    let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_w);
    let dst_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_h);

    let mut dst = vec![0u8; (dst_w as usize).saturating_mul(dst_h as usize).saturating_mul(4)];
    for dy in 0..dst_h {
        let sy = ((u64::from(dy) * u64::from(src_h)) / u64::from(dst_h))
            .min(u64::from(src_h.saturating_sub(1))) as u32;
        for dx in 0..dst_w {
            let sx = ((u64::from(dx) * u64::from(src_w)) / u64::from(dst_w))
                .min(u64::from(src_w.saturating_sub(1))) as u32;
            let src_idx = ((sy as usize).saturating_mul(src_w as usize) + sx as usize) * 4;
            let dst_idx = ((dy as usize).saturating_mul(dst_w as usize) + dx as usize) * 4;
            if let (Some(src_px), Some(dst_px)) = (
                src_rgba.get(src_idx..src_idx + 4),
                dst.get_mut(dst_idx..dst_idx + 4),
            ) {
                dst_px.copy_from_slice(src_px);
            }
        }
    }
    (dst_w, dst_h, dst)
}

/// Pure UI state machine for the ACP Chat Pane (threads, active agent/Skills, streaming turns,
/// collapsible tool-call step cards, and preview job collection).
#[derive(Debug, Clone)]
pub struct ChatPaneState {
    selected_profile: ChatAgentProfile,
    preferred_thread_id: Option<String>,
    threads: Vec<ChatThreadSummary>,
    unreadable_chats: Vec<UnreadableChat>,
    more_unreadable_chats: usize,
    active_thread: Option<ChatThread>,
    /// Daemon profile of the loaded active thread, preserved across local profile switches so
    /// stale WebSocket config updates can be scoped to the profile they belong to.
    active_thread_origin_profile: Option<ChatAgentProfile>,
    active_skills: Vec<ActiveSkillBadge>,
    expanded_steps: HashSet<String>,
    last_sequences: HashMap<(String, String), u64>,
    /// What the pane shows of the active thread may differ from what the daemon has: a turn ended
    /// or an event went missing.
    needs_refresh: bool,
    cancel_requested: bool,
    chat_error: Option<String>,
    agent_status: HashMap<ChatAgentProfile, ChatAgentStatus>,
    /// Latest session configuration reported by each agent profile.
    pub session_config: HashMap<ChatAgentProfile, ChatSessionConfigState>,
    /// Live session configuration of the active thread, when the daemon reported one.
    pub thread_session_config: Option<ChatSessionConfigState>,
    /// Latest prompt content capabilities reported by each agent profile.
    pub prompt_capabilities: HashMap<ChatAgentProfile, ChatPromptCapabilities>,
    /// Attachments staged in the composer, in insertion order.
    pub staged_attachments: Vec<StagedChatAttachment>,
    /// Whether a file drag is currently hovering the composer drop target.
    pub drop_hovered: bool,
    fallback_permission_policy: ChatFallbackPermissionPolicy,
    /// Questions agents are waiting on, oldest first.
    pending_permissions: Vec<ChatPermissionPrompt>,
    revision: u64,
}

impl ChatPaneState {
    pub fn new(initial_profile: ChatAgentProfile) -> Self {
        Self {
            selected_profile: initial_profile,
            preferred_thread_id: None,
            threads: Vec::new(),
            unreadable_chats: Vec::new(),
            more_unreadable_chats: 0,
            active_thread: None,
            active_thread_origin_profile: None,
            active_skills: Vec::new(),
            expanded_steps: HashSet::new(),
            last_sequences: HashMap::new(),
            needs_refresh: false,
            cancel_requested: false,
            chat_error: None,
            agent_status: HashMap::new(),
            session_config: HashMap::new(),
            thread_session_config: None,
            prompt_capabilities: HashMap::new(),
            staged_attachments: Vec::new(),
            drop_hovered: false,
            fallback_permission_policy: ChatFallbackPermissionPolicy::Ask,
            pending_permissions: Vec::new(),
            revision: 0,
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn active_profile(&self) -> ChatAgentProfile {
        self.selected_profile
    }

    pub fn selected_profile(&self) -> ChatAgentProfile {
        self.selected_profile
    }


    pub fn set_selected_profile(&mut self, profile: ChatAgentProfile) {
        self.selected_profile = profile;
        self.thread_session_config = None;
        if let Some(thread) = self.active_thread.as_mut() {
            thread.profile = profile;
        }
        self.bump_revision();
    }

    /// Active session configuration: the live thread's options when known, otherwise the
    /// selected profile's latest advertised options.
    pub fn active_session_config(&self) -> Option<&ChatSessionConfigState> {
        self.thread_session_config
            .as_ref()
            .or_else(|| self.session_config.get(&self.selected_profile))
    }

    /// Prompt content capabilities advertised by the selected profile (fail-closed default).
    pub fn active_prompt_capabilities(&self) -> ChatPromptCapabilities {
        self.prompt_capabilities
            .get(&self.selected_profile)
            .copied()
            .unwrap_or_default()
    }

    /// Fallback permission policy for the active thread.
    pub fn active_fallback_policy(&self) -> ChatFallbackPermissionPolicy {
        self.fallback_permission_policy
    }

    /// Effective composer preferences for the active thread or the next new thread.
    pub fn active_preferences(&self) -> ChatThreadPreferences {
        let config = self.active_session_config();
        let model_id = config
            .and_then(ChatSessionConfigState::model_option)
            .map(|option| option.current_value.clone())
            .filter(|value| !value.is_empty());
        let effort_id = config
            .and_then(ChatSessionConfigState::effort_option)
            .map(|option| option.current_value.clone())
            .filter(|value| !value.is_empty());
        let mode_id = config
            .and_then(ChatSessionConfigState::mode_option)
            .map(|option| option.current_value.clone())
            .filter(|value| !value.is_empty());
        let stored = self.active_thread.as_ref().map(|thread| &thread.preferences);
        ChatThreadPreferences {
            model_id: model_id.or_else(|| stored.and_then(|p| p.model_id.clone())),
            effort_id: effort_id.or_else(|| stored.and_then(|p| p.effort_id.clone())),
            mode_id: mode_id.or_else(|| stored.and_then(|p| p.mode_id.clone())),
            fallback_permission_policy: self.fallback_permission_policy,
        }
    }

    /// Applies the session configuration and prompt capabilities returned with an agent status
    /// check. `None` configuration clears any previously advertised options for that profile.
    pub fn apply_agent_status_config(
        &mut self,
        profile: ChatAgentProfile,
        config: Option<ChatSessionConfigState>,
        capabilities: Option<ChatPromptCapabilities>,
    ) {
        match config {
            Some(config) => {
                self.session_config.insert(profile, config.clone());
                if self.selected_profile == profile
                    && self.active_thread_origin_profile == Some(profile)
                    && let Some(preferences) = self
                        .active_thread
                        .as_ref()
                        .map(|thread| thread.preferences.clone())
                {
                    let mut effective = config;
                    overlay_thread_preferences_on_config(&mut effective, &preferences);
                    self.thread_session_config = Some(effective);
                }
            }
            None => {
                let _ = self.session_config.remove(&profile);
                if self.selected_profile == profile
                    && self.active_thread_origin_profile == Some(profile)
                {
                    self.thread_session_config = None;
                }
            }
        }
        if let Some(caps) = capabilities {
            self.prompt_capabilities.insert(profile, caps);
        }
        self.bump_revision();
    }

    /// Applies a live session configuration update for the active thread.
    pub fn apply_session_config_update(&mut self, config: ChatSessionConfigState) {
        if let Some(thread) = self.active_thread.as_mut() {
            if let Some(option) = config.model_option()
                && !option.current_value.is_empty()
            {
                thread.preferences.model_id = Some(option.current_value.clone());
            }
            if let Some(option) = config.effort_option()
                && !option.current_value.is_empty()
            {
                thread.preferences.effort_id = Some(option.current_value.clone());
            }
            if let Some(option) = config.mode_option()
                && !option.current_value.is_empty()
            {
                thread.preferences.mode_id = Some(option.current_value.clone());
            }
        }
        self.thread_session_config = Some(config);
        self.bump_revision();
    }

    /// Optimistically applies a picked configuration choice by option id and value.
    pub fn apply_config_choice(&mut self, option_id: &str, value: &str) -> bool {
        let mut config = match self
            .thread_session_config
            .as_ref()
            .or_else(|| self.session_config.get(&self.selected_profile))
        {
            Some(config) => config.clone(),
            None => return false,
        };
        let category = {
            let Some(option) = config.options.iter_mut().find(|opt| opt.id == option_id) else {
                return false;
            };
            if !option.options.iter().any(|choice| choice.value == value) {
                return false;
            }
            option.current_value = value.to_string();
            option.category
        };
        self.thread_session_config = Some(config);
        if let Some(thread) = self.active_thread.as_mut() {
            match category {
                ChatSessionConfigCategory::Model => {
                    thread.preferences.model_id = Some(value.to_string());
                }
                ChatSessionConfigCategory::ThoughtLevel => {
                    thread.preferences.effort_id = Some(value.to_string());
                }
                ChatSessionConfigCategory::Mode => {
                    thread.preferences.mode_id = Some(value.to_string());
                }
                ChatSessionConfigCategory::Other => {}
            }
        }
        self.bump_revision();
        true
    }

    /// Sets the fallback permission policy used when an agent advertises no modes.
    pub fn set_fallback_permission_policy(&mut self, policy: ChatFallbackPermissionPolicy) {
        let thread_changed = self
            .active_thread
            .as_ref()
            .is_some_and(|thread| thread.preferences.fallback_permission_policy != policy);
        if self.fallback_permission_policy != policy || thread_changed {
            self.fallback_permission_policy = policy;
            if let Some(thread) = self.active_thread.as_mut() {
                thread.preferences.fallback_permission_policy = policy;
            }
            self.bump_revision();
        }
    }

    /// Staged composer attachments.
    pub fn staged_attachments(&self) -> &[StagedChatAttachment] {
        &self.staged_attachments
    }

    /// Whether a file drag is hovering the composer drop target.
    pub fn drop_hovered(&self) -> bool {
        self.drop_hovered
    }

    /// Updates the composer drop-hover highlight.
    pub fn set_drop_hovered(&mut self, hovered: bool) {
        if self.drop_hovered != hovered {
            self.drop_hovered = hovered;
            self.bump_revision();
        }
    }

    /// Stages local filesystem attachments, deduplicating by path and capping at
    /// [`MAX_ATTACHMENTS`].
    pub fn stage_local_files(&mut self, paths: &[PathBuf]) {
        let mut changed = false;
        for path in paths {
            if self.staged_attachments.len() >= MAX_ATTACHMENTS {
                break;
            }
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| path.to_string_lossy().trim().to_string());
            if name.is_empty() {
                continue;
            }
            let candidate = StagedChatAttachment::LocalFile {
                path: path.clone(),
                name,
            };
            if !self
                .staged_attachments
                .iter()
                .any(|item| same_staged_attachment(item, &candidate))
            {
                self.staged_attachments.push(candidate);
                changed = true;
            }
        }
        if changed {
            self.bump_revision();
        }
    }

    /// Stages a project Smart Media or Copy Doc asset, deduplicating and capping at
    /// [`MAX_ATTACHMENTS`].
    pub fn stage_project_asset(&mut self, asset: ProjectAttachableAsset) {
        if self.staged_attachments.len() >= MAX_ATTACHMENTS {
            return;
        }
        let candidate = asset.into_staged();
        if self
            .staged_attachments
            .iter()
            .any(|item| same_staged_attachment(item, &candidate))
        {
            return;
        }
        self.staged_attachments.push(candidate);
        self.bump_revision();
    }

    /// Removes the staged attachment at `idx`, returning it when present.
    pub fn remove_staged_attachment(&mut self, idx: usize) -> Option<StagedChatAttachment> {
        if idx >= self.staged_attachments.len() {
            return None;
        }
        let removed = self.staged_attachments.remove(idx);
        self.bump_revision();
        Some(removed)
    }

    /// Clears all staged composer attachments and any drag hover state.
    pub fn clear_staged_attachments(&mut self) {
        if self.staged_attachments.is_empty() && !self.drop_hovered {
            return;
        }
        self.staged_attachments.clear();
        self.drop_hovered = false;
        self.bump_revision();
    }

    /// Whether the composer can submit with `text`: prompts may be attachments-only.
    pub fn can_submit_prompt(&self, text: &str) -> bool {
        !text.trim().is_empty() || !self.staged_attachments.is_empty()
    }

    /// Last known reachability of `profile`; `None` until it has been checked.
    pub fn agent_status(&self, profile: ChatAgentProfile) -> Option<&ChatAgentStatus> {
        self.agent_status.get(&profile)
    }

    pub fn set_agent_status(&mut self, profile: ChatAgentProfile, status: ChatAgentStatus) {
        self.agent_status.insert(profile, status);
        self.bump_revision();
    }

    /// Marks `profile` as being checked and returns true when a check should be sent. A check
    /// or an install already in flight is never interrupted; a ready agent is re-checked only
    /// when `force` is set. The mock agent is a test double shipped with Zonda and is never
    /// checked.
    pub fn begin_agent_check(&mut self, profile: ChatAgentProfile, force: bool) -> bool {
        if profile == ChatAgentProfile::Mock {
            return false;
        }
        match self.agent_status.get(&profile) {
            Some(ChatAgentStatus::Checking | ChatAgentStatus::Installing) => return false,
            Some(ChatAgentStatus::Ready) if !force => return false,
            _ => {}
        }
        self.set_agent_status(profile, ChatAgentStatus::Checking);
        true
    }

    /// Marks `profile` as being installed and returns true when an install should be sent:
    /// only from a state that offers one (see [`ChatAgentStatus::offers_install`]).
    pub fn begin_agent_install(&mut self, profile: ChatAgentProfile) -> bool {
        let offered = self
            .agent_status
            .get(&profile)
            .is_some_and(ChatAgentStatus::offers_install);
        if !offered {
            return false;
        }
        self.set_agent_status(profile, ChatAgentStatus::Installing);
        true
    }

    /// The oldest question the agent of the thread on screen is waiting on.
    pub fn current_permission(&self) -> Option<&ChatPermissionPrompt> {
        let thread_id = self.active_thread.as_ref().map(|t| t.id.as_str())?;
        self.pending_permissions
            .iter()
            .find(|prompt| prompt.thread_id == thread_id)
    }

    /// Whether any thread currently has an unanswered agent permission request.
    pub fn has_pending_permissions(&self) -> bool {
        !self.pending_permissions.is_empty()
    }

    /// Returns the oldest pending permission across all threads, preferring the active thread.
    pub fn next_pending_permission(&self) -> Option<&ChatPermissionPrompt> {
        self.current_permission()
            .or_else(|| self.pending_permissions.first())
    }

    /// Whether `thread_id` has an unanswered agent permission request.
    pub fn thread_has_pending_permission(&self, thread_id: &str) -> bool {
        self.pending_permissions
            .iter()
            .any(|prompt| prompt.thread_id == thread_id)
    }

    /// Queues a question an agent is waiting on. Returns false for one already queued, or
    /// when too many are waiting.
    pub fn push_permission_request(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        request: ChatPermissionRequest,
    ) -> bool {
        let known = self.pending_permissions.iter().any(|prompt| {
            prompt.thread_id == thread_id && prompt.request.request_id == request.request_id
        });
        if known || self.pending_permissions.len() >= MAX_PENDING_PERMISSIONS {
            return false;
        }
        self.pending_permissions.push(ChatPermissionPrompt {
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
            request,
        });
        self.bump_revision();
        true
    }

    /// Removes a question once it has been answered, returning it.
    pub fn take_permission(
        &mut self,
        thread_id: &str,
        request_id: &str,
    ) -> Option<ChatPermissionPrompt> {
        let index = self.pending_permissions.iter().position(|prompt| {
            prompt.thread_id == thread_id && prompt.request.request_id == request_id
        })?;
        let prompt = self.pending_permissions.remove(index);
        self.bump_revision();
        Some(prompt)
    }

    /// Drops every question of `thread_id`, or only those of `turn_id` when given: a turn
    /// that has ended or been cancelled is no longer waiting on anything.
    pub fn clear_permissions(&mut self, thread_id: &str, turn_id: Option<&str>) {
        let before = self.pending_permissions.len();
        self.pending_permissions.retain(|prompt| {
            prompt.thread_id != thread_id || turn_id.is_some_and(|turn| prompt.turn_id != turn)
        });
        if self.pending_permissions.len() != before {
            self.bump_revision();
        }
    }

    pub fn preferred_thread_id(&self) -> Option<&str> {
        self.preferred_thread_id.as_deref()
    }

    pub fn set_preferred_thread_id(&mut self, thread_id: Option<String>) {
        self.preferred_thread_id = thread_id;
        self.bump_revision();
    }

    pub fn threads(&self) -> &[ChatThreadSummary] {
        &self.threads
    }

    pub fn set_threads(&mut self, threads: Vec<ChatThreadSummary>) {
        if let Some(active_id) = self.active_thread.as_ref().map(|thread| thread.id.as_str())
            && let Some(summary) = threads.iter().find(|summary| summary.id == active_id)
        {
            self.active_thread_origin_profile = Some(summary.profile);
        }
        self.threads = threads;
        self.bump_revision();
    }

    /// Chat files of the project that could not be read, so they are missing from
    /// [`Self::threads`]. With very many, only the first; see [`Self::unreadable_chat_count`].
    pub fn unreadable_chats(&self) -> &[UnreadableChat] {
        &self.unreadable_chats
    }

    pub fn unreadable_chat_count(&self) -> usize {
        self.unreadable_chats
            .len()
            .saturating_add(self.more_unreadable_chats)
    }

    pub(crate) fn set_listing(&mut self, listing: ChatListing) {
        self.unreadable_chats = listing.unreadable;
        self.more_unreadable_chats = listing.more_unreadable;
        self.set_threads(listing.threads);
    }

    /// Lists a thread the daemon just returned, for when the list itself could not be refreshed.
    pub(crate) fn list_thread(&mut self, thread: &ChatThread) {
        let summary = ChatThreadSummary {
            id: thread.id.clone(),
            profile: thread.profile,
            title: thread.title.clone(),
            turn_count: thread.turns.len(),
            created_at: thread.created_at.clone(),
            updated_at: thread.updated_at.clone(),
        };
        match self.threads.iter_mut().find(|known| known.id == thread.id) {
            Some(known) => *known = summary,
            None => self.threads.insert(0, summary),
        }
        self.bump_revision();
    }

    /// Records the daemon-confirmed profile of the active thread after a prompt submission.
    pub(crate) fn sync_active_thread_profile(&mut self, profile: ChatAgentProfile) {
        if let Some(thread) = self.active_thread.as_mut() {
            thread.profile = profile;
        }
        self.active_thread_origin_profile = Some(profile);
    }

    /// Whether a profile-less WebSocket config update is scoped to the selected profile.
    pub fn accepts_ws_session_config_update(&self) -> bool {
        if let Some(origin) = self.active_thread_origin_profile {
            return origin == self.selected_profile;
        }
        if self.active_thread.is_some() {
            return true;
        }
        if let Some(preferred) = self.preferred_thread_id.as_deref()
            && let Some(summary) = self.threads.iter().find(|thread| thread.id == preferred)
        {
            return summary.profile == self.selected_profile;
        }
        true
    }

    /// Returns the preferred thread id, allocating a fresh valid id when none exists yet.
    pub(crate) fn ensure_preferred_thread_id(&mut self) -> String {
        if let Some(existing) = self.preferred_thread_id.clone() {
            return existing;
        }
        let allocated = allocate_thread_id();
        self.preferred_thread_id = Some(allocated.clone());
        self.bump_revision();
        allocated
    }

    pub fn active_skills(&self) -> &[ActiveSkillBadge] {
        &self.active_skills
    }

    pub fn set_active_skills(&mut self, skills: Vec<ActiveSkillBadge>) {
        self.active_skills = skills;
        self.bump_revision();
    }

    pub fn active_thread(&self) -> Option<&ChatThread> {
        self.active_thread.as_ref()
    }

    pub fn chat_error(&self) -> Option<&str> {
        self.chat_error.as_deref()
    }

    pub fn set_chat_error(&mut self, err: Option<String>) {
        self.chat_error = err;
        self.bump_revision();
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel_requested
    }

    pub fn set_cancel_requested(&mut self, requested: bool) {
        self.cancel_requested = requested;
        self.bump_revision();
    }

    pub fn reset_for_project(&mut self) {
        self.threads.clear();
        self.unreadable_chats.clear();
        self.more_unreadable_chats = 0;
        self.needs_refresh = false;
        self.active_thread = None;
        self.active_thread_origin_profile = None;
        self.thread_session_config = None;
        self.active_skills.clear();
        self.expanded_steps.clear();
        self.last_sequences.clear();
        self.pending_permissions.clear();
        self.staged_attachments.clear();
        self.drop_hovered = false;
        self.fallback_permission_policy = ChatFallbackPermissionPolicy::Ask;
        self.cancel_requested = false;
        self.chat_error = None;
        self.bump_revision();
    }

    /// Transitions any locally streaming turn out of `Running` when the daemon disconnects so the
    /// UI never remains permanently stuck in `Streaming…`.
    pub(crate) fn mark_disconnected(&mut self, reason: Option<String>) {
        self.cancel_requested = false;
        self.last_sequences.clear();
        self.pending_permissions.clear();
        if let Some(thread) = self.active_thread.as_mut() {
            for turn in &mut thread.turns {
                if turn.status == ChatTurnStatus::Running {
                    turn.status = ChatTurnStatus::Failed;
                    turn.stop_reason = Some(ChatStopReason::Error);
                    if turn.error.is_none() {
                        turn.error = reason.clone();
                    }
                }
            }
        }
        self.bump_revision();
    }

    pub fn clear_active_thread(&mut self) {
        self.active_thread = None;
        self.active_thread_origin_profile = None;
        self.thread_session_config = None;
        self.expanded_steps.clear();
        self.cancel_requested = false;
        self.chat_error = None;
        self.bump_revision();
    }

    pub fn select_loaded_thread(&mut self, thread: ChatThread) {
        let same_thread = self
            .active_thread
            .as_ref()
            .is_some_and(|existing| existing.id == thread.id);
        let was_preferred_thread =
            self.preferred_thread_id.as_deref() == Some(thread.id.as_str());
        if !same_thread {
            self.expanded_steps.clear();
            self.cancel_requested = false;
            if !was_preferred_thread {
                self.thread_session_config = None;
            }
        }
        self.fallback_permission_policy = thread.preferences.fallback_permission_policy;
        let thread_profile = thread.profile;
        let preferences = thread.preferences.clone();
        if same_thread && let Some(config) = self.thread_session_config.as_mut() {
            overlay_thread_preferences_on_config(config, &preferences);
        } else if let Some(base) = self.session_config.get(&thread_profile) {
            let mut effective = base.clone();
            overlay_thread_preferences_on_config(&mut effective, &preferences);
            self.thread_session_config = Some(effective);
        } else if let Some(config) = self.thread_session_config.as_mut() {
            overlay_thread_preferences_on_config(config, &preferences);
        }
        self.selected_profile = thread_profile;
        self.active_thread_origin_profile = Some(thread_profile);
        self.preferred_thread_id = Some(thread.id.clone());
        self.active_thread = Some(thread);
        self.chat_error = None;
        self.bump_revision();
    }

    /// Shows `thread` as read from the daemon and goes on with the stream from there: events up to
    /// `live_sequence` are in `thread` already and are ignored when they arrive. When the pane is
    /// further along than that, it keeps the running turn it shows. `None` means that no turn is
    /// running, so `thread` is all there is.
    pub fn apply_thread_snapshot(&mut self, mut thread: ChatThread, live_sequence: Option<u64>) {
        self.take_over_running_turn(&mut thread, live_sequence);
        self.drop_questions_of_ended_turns(&thread);
        self.select_loaded_thread(thread);
    }

    /// Like [`Self::apply_thread_snapshot`] for the thread on screen, but keeps what the person
    /// chose in the composer and any error shown. Returns `false` for another thread.
    pub(crate) fn refresh_active_thread(&mut self, snapshot: ChatThreadSnapshot) -> bool {
        let ChatThreadSnapshot {
            mut thread,
            live_sequence,
        } = snapshot;
        if self
            .active_thread
            .as_ref()
            .is_none_or(|active| active.id != thread.id)
        {
            return false;
        }
        self.take_over_running_turn(&mut thread, live_sequence);
        self.drop_questions_of_ended_turns(&thread);
        if let Some(active) = self.active_thread.as_mut() {
            active.turns = thread.turns;
            active.title = thread.title;
            active.updated_at = thread.updated_at;
        }
        self.bump_revision();
        true
    }

    /// The end of a turn takes its questions away, but this client may have missed that.
    fn drop_questions_of_ended_turns(&mut self, thread: &ChatThread) {
        self.pending_permissions.retain(|prompt| {
            prompt.thread_id != thread.id
                || thread.turns.iter().any(|turn| {
                    turn.turn_id == prompt.turn_id && turn.status == ChatTurnStatus::Running
                })
        });
    }

    fn take_over_running_turn(&mut self, thread: &mut ChatThread, live_sequence: Option<u64>) {
        let running = thread
            .turns
            .iter_mut()
            .rfind(|turn| turn.status == ChatTurnStatus::Running);
        let (Some(sequence), Some(turn)) = (live_sequence, running) else {
            self.cancel_requested = false;
            return;
        };
        let key = (thread.id.clone(), turn.turn_id.clone());
        let is_behind = self
            .last_sequences
            .get(&key)
            .is_some_and(|shown| *shown > sequence);
        let shown = self
            .active_thread
            .as_ref()
            .filter(|active| is_behind && active.id == thread.id)
            .and_then(|active| active.turns.iter().find(|t| t.turn_id == turn.turn_id));
        match shown {
            Some(shown) => *turn = shown.clone(),
            None => {
                self.last_sequences.insert(key, sequence);
            }
        }
    }

    /// Whether the active thread has to be read from the daemon again. Asking clears the need.
    pub(crate) fn take_refresh_request(&mut self) -> bool {
        std::mem::take(&mut self.needs_refresh)
    }

    pub fn is_turn_running(&self) -> bool {
        self.active_thread.as_ref().is_some_and(|thread| {
            thread
                .turns
                .iter()
                .any(|turn| turn.status == ChatTurnStatus::Running)
        })
    }

    /// Inserts or reconciles a running optimistic turn for `thread_id`.
    pub fn begin_optimistic_turn(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        turn_index: u64,
        prompt: String,
        started_at: String,
    ) {
        let Some(thread) = self.active_thread.as_mut() else {
            return;
        };
        if thread.id != thread_id {
            return;
        }
        self.cancel_requested = false;
        self.chat_error = None;
        if let Some(existing) = thread.turns.iter_mut().find(|t| t.turn_id == turn_id) {
            existing.prompt = prompt;
            existing.turn_index = turn_index;
            if existing.started_at.is_empty() {
                existing.started_at = started_at;
            }
            self.bump_revision();
            return;
        }
        thread.turns.push(ChatTurn {
            turn_id: turn_id.to_string(),
            turn_index,
            prompt,
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            attachments: Vec::new(),
            status: ChatTurnStatus::Running,
            stop_reason: None,
            error: None,
            started_at,
            completed_at: None,
            snapshot_link: None,
            diff_summary: None,
        });
        if let Some(summary) = self.threads.iter_mut().find(|s| s.id == thread_id) {
            summary.turn_count = thread.turns.len();
        }
        self.bump_revision();
    }

    /// Fills optimistic attachment metadata on `turn_id` when the persisted turn has not yet
    /// synced its attachment records back from disk. Leaves authoritative records untouched.
    pub(crate) fn fill_optimistic_turn_attachments(
        &mut self,
        turn_id: &str,
        attachments: Vec<ChatAttachmentRecord>,
    ) -> bool {
        if attachments.is_empty() {
            return false;
        }
        let Some(thread) = self.active_thread.as_mut() else {
            return false;
        };
        let Some(turn) = thread.turns.iter_mut().find(|t| t.turn_id == turn_id) else {
            return false;
        };
        if !turn.attachments.is_empty() {
            return false;
        }
        turn.attachments = attachments;
        self.bump_revision();
        true
    }

    /// Restores pending attachments on failed send, merging with any newly staged ones in order
    /// and respecting [`MAX_ATTACHMENTS`].
    pub(crate) fn restore_pending_attachments(&mut self, pending: Vec<StagedChatAttachment>) {
        if pending.is_empty() {
            return;
        }
        let newly_staged = std::mem::take(&mut self.staged_attachments);
        let mut merged = Vec::new();
        for attachment in pending.into_iter().chain(newly_staged) {
            if merged.len() >= MAX_ATTACHMENTS {
                break;
            }
            if !merged
                .iter()
                .any(|item| same_staged_attachment(item, &attachment))
            {
                merged.push(attachment);
            }
        }
        self.staged_attachments = merged;
        self.bump_revision();
    }

    /// Attaches a persisted [`TurnSnapshotLink`] and [`TurnDiffSummary`] to an existing turn in
    /// the active thread (for live Turn Receipt rendering right as a mutating turn finishes).
    pub fn apply_turn_receipt(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        snapshot_link: TurnSnapshotLink,
        diff_summary: TurnDiffSummary,
    ) -> bool {
        let Some(thread) = self.active_thread.as_mut() else {
            return false;
        };
        if thread.id != thread_id {
            return false;
        }
        let Some(turn) = thread.turns.iter_mut().find(|t| t.turn_id == turn_id) else {
            return false;
        };
        if turn.snapshot_link.as_ref() == Some(&snapshot_link)
            && turn.diff_summary.as_ref() == Some(&diff_summary)
        {
            return false;
        }
        turn.snapshot_link = Some(snapshot_link);
        turn.diff_summary = Some(diff_summary);
        self.bump_revision();
        true
    }

    /// Applies an ordered streaming [`ChatAgentEvent`] to the active thread.
    ///
    /// Returns `true` when state changed; ignores events for other threads, duplicate/stale
    /// sequence numbers and anything that arrives for a turn that has already ended.
    pub fn apply_agent_event(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        sequence: u64,
        event: ChatAgentEvent,
    ) -> bool {
        // A turn that has ended is no longer waiting on any question, whichever thread is
        // on screen.
        if matches!(
            event,
            ChatAgentEvent::TurnCompleted { .. } | ChatAgentEvent::TurnFailed { .. }
        ) {
            self.clear_permissions(thread_id, Some(turn_id));
        }
        if self
            .active_thread
            .as_ref()
            .is_none_or(|thread| thread.id != thread_id)
        {
            return false;
        }
        if sequence == 0 {
            return false;
        }
        let known_turn = self
            .active_thread
            .as_ref()
            .and_then(|thread| thread.turns.iter().find(|turn| turn.turn_id == turn_id));
        if known_turn.is_some_and(|turn| turn.status != ChatTurnStatus::Running) {
            return false;
        }

        let is_known_turn = known_turn.is_some();
        let seq_key = (thread_id.to_string(), turn_id.to_string());
        let last_seq = self.last_sequences.get(&seq_key).copied().unwrap_or(0);
        if sequence <= last_seq {
            return false;
        }
        if !is_known_turn || sequence > last_seq.saturating_add(1) {
            self.needs_refresh = true;
        }
        self.last_sequences.insert(seq_key, sequence);

        if matches!(
            &event,
            ChatAgentEvent::ConfigOptionsUpdated { .. } | ChatAgentEvent::CurrentModeUpdated { .. }
        ) {
            return false;
        }

        let Some(thread) = self.active_thread.as_mut() else {
            return false;
        };
        let turn = match thread.turns.iter_mut().position(|t| t.turn_id == turn_id) {
            Some(idx) => match thread.turns.get_mut(idx) {
                Some(t) => t,
                None => return false,
            },
            None => {
                let next_index = (thread.turns.len() as u64).saturating_add(1);
                thread.turns.push(ChatTurn {
                    turn_id: turn_id.to_string(),
                    turn_index: next_index,
                    prompt: String::new(),
                    assistant_text: String::new(),
                    thought_text: None,
                    steps: Vec::new(),
                    attachments: Vec::new(),
                    status: ChatTurnStatus::Running,
                    stop_reason: None,
                    error: None,
                    started_at: String::new(),
                    completed_at: None,
                    snapshot_link: None,
                    diff_summary: None,
                });
                match thread.turns.last_mut() {
                    Some(t) => t,
                    None => return false,
                }
            }
        };

        match event {
            ChatAgentEvent::MessageChunk { text } => {
                turn.assistant_text.push_str(&text);
            }
            ChatAgentEvent::ThoughtChunk { text } => {
                let target = turn.thought_text.get_or_insert_with(String::new);
                target.push_str(&text);
            }
            ChatAgentEvent::ToolCall(step) => {
                if let Some(existing) = turn
                    .steps
                    .iter_mut()
                    .find(|s| s.tool_call_id == step.tool_call_id)
                {
                    existing.title = step.title;
                    if step.kind.is_some() {
                        existing.kind = step.kind;
                    }
                    existing.status = step.status;
                    if step.raw_input.is_some() {
                        existing.raw_input = step.raw_input;
                    }
                } else if turn.steps.len() < MAX_STEPS_PER_TURN {
                    turn.steps.push(ChatToolCallRecord {
                        tool_call_id: step.tool_call_id,
                        title: step.title,
                        kind: step.kind,
                        status: step.status,
                        raw_input: step.raw_input,
                        raw_output: None,
                        text_offset: Some(turn.assistant_text.len() as u64),
                    });
                }
            }
            ChatAgentEvent::ToolCallUpdate(update) => {
                if let Some(existing) = turn
                    .steps
                    .iter_mut()
                    .find(|s| s.tool_call_id == update.tool_call_id)
                {
                    if let Some(title) = update.title {
                        existing.title = title;
                    }
                    if let Some(status) = update.status {
                        existing.status = status;
                    }
                    if update.raw_output.is_some() {
                        existing.raw_output = update.raw_output;
                    }
                } else if turn.steps.len() < MAX_STEPS_PER_TURN {
                    turn.steps.push(ChatToolCallRecord {
                        title: update.title.unwrap_or_else(|| update.tool_call_id.clone()),
                        tool_call_id: update.tool_call_id,
                        kind: None,
                        status: update.status.unwrap_or(ChatToolCallStatus::InProgress),
                        raw_input: None,
                        raw_output: update.raw_output,
                        text_offset: Some(turn.assistant_text.len() as u64),
                    });
                }
            }
            ChatAgentEvent::TurnCompleted { stop_reason } => {
                turn.stop_reason = Some(stop_reason);
                turn.status = match stop_reason {
                    ChatStopReason::Cancelled => ChatTurnStatus::Cancelled,
                    ChatStopReason::Error => ChatTurnStatus::Failed,
                    ChatStopReason::EndTurn
                    | ChatStopReason::MaxTokens
                    | ChatStopReason::Refusal => ChatTurnStatus::Completed,
                };
                self.cancel_requested = false;
                self.needs_refresh = true;
            }
            ChatAgentEvent::TurnFailed { error } => {
                turn.status = ChatTurnStatus::Failed;
                turn.stop_reason = Some(ChatStopReason::Error);
                turn.error = Some(error.clone());
                self.cancel_requested = false;
                self.needs_refresh = true;
                self.chat_error = Some(error);
            }
            ChatAgentEvent::ConfigOptionsUpdated { .. }
            | ChatAgentEvent::CurrentModeUpdated { .. } => {}
        }

        if let Some(summary) = self.threads.iter_mut().find(|s| s.id == thread_id) {
            summary.turn_count = thread.turns.len();
        }
        self.bump_revision();
        true
    }

    pub fn is_step_expanded(&self, tool_call_id: &str) -> bool {
        self.expanded_steps.contains(tool_call_id)
    }

    /// Toggles the expanded state of `tool_call_id` and returns the new expanded state (`true` = expanded).
    pub fn toggle_step_expanded(&mut self, tool_call_id: &str) -> bool {
        let expanded = if self.expanded_steps.contains(tool_call_id) {
            let _ = self.expanded_steps.remove(tool_call_id);
            false
        } else {
            self.expanded_steps.insert(tool_call_id.to_string());
            true
        };
        self.bump_revision();
        expanded
    }

    /// Purely collects deduplicated [`ChatPreviewJob`]s for all `render_frame` visual QA captures
    /// referenced by the active thread (zero filesystem I/O on the UI thread).
    pub fn collect_preview_jobs(&self, project_dir: &Path) -> Vec<ChatPreviewJob> {
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();
        let Some(thread) = self.active_thread.as_ref() else {
            return jobs;
        };

        for turn in &thread.turns {
            for step in &turn.steps {
                let Some(raw_output) = step.raw_output.as_ref() else {
                    continue;
                };
                for preview in extract_render_frame_previews(raw_output) {
                    let Some(path_key) = preview.path_key() else {
                        continue;
                    };
                    let key = ChatPreviewKey {
                        project_dir: project_dir.to_path_buf(),
                        path_key: path_key.to_string(),
                        sha256: preview.sha256.clone(),
                    };
                    if seen.insert(key.clone()) {
                        jobs.push(ChatPreviewJob { key, preview });
                    }
                }
            }
        }
        jobs
    }

    /// Formats a tool-call JSON input/output payload into a bounded, UTF-8 safe pretty string.
    pub fn format_step_payload(value: &Value) -> String {
        Self::format_step_payload_sanitized(value, None, false)
    }

    /// Formats a tool-call JSON payload with optional headless `project_dir` path sanitization so
    /// headless snapshots stay pixel-deterministic across ephemeral temporary directories.
    ///
    /// Streams JSON serialization into a bounded writer so oversized payloads terminate early
    /// instead of allocating and pretty-printing megabytes on the UI thread.
    pub fn format_step_payload_sanitized(
        value: &Value,
        project_dir: Option<&Path>,
        headless: bool,
    ) -> String {
        let sanitize_dir = if headless {
            project_dir
                .map(|d| d.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let write_limit = if sanitize_dir.is_some() {
            MAX_FORMATTED_PAYLOAD_BYTES.saturating_add(1024)
        } else {
            MAX_FORMATTED_PAYLOAD_BYTES.saturating_add(4)
        };
        let mut writer = BoundedPayloadWriter::new(write_limit);
        let serialize_res = serde_json::to_writer_pretty(&mut writer, value);
        if serialize_res.is_err() && !writer.truncated {
            return "{}".to_string();
        }
        let truncated = writer.truncated;
        let pretty = writer.into_utf8_prefix();
        let cleaned = match sanitize_dir.as_deref() {
            Some(dir_str) => pretty.replace(dir_str, "<project>"),
            None => pretty,
        };

        if !truncated && cleaned.len() <= MAX_FORMATTED_PAYLOAD_BYTES {
            return cleaned;
        }

        let suffix = "\n…";
        let max_prefix = MAX_FORMATTED_PAYLOAD_BYTES.saturating_sub(suffix.len());
        let mut cutoff = max_prefix.min(cleaned.len());
        while cutoff > 0 && !cleaned.is_char_boundary(cutoff) {
            cutoff = cutoff.saturating_sub(1);
        }
        let mut bounded = cleaned
            .get(..cutoff)
            .unwrap_or_default()
            .to_string();
        bounded.push_str(suffix);
        bounded
    }
}

struct BoundedPayloadWriter {
    buf: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl BoundedPayloadWriter {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::with_capacity(limit.min(4_096)),
            limit,
            truncated: false,
        }
    }

    fn into_utf8_prefix(mut self) -> String {
        // Trim up to 3 trailing bytes if truncation split a multi-byte UTF-8 sequence.
        let mut valid_len = self.buf.len();
        for _ in 0..4 {
            let Some(slice) = self.buf.get(..valid_len) else {
                valid_len = 0;
                break;
            };
            match std::str::from_utf8(slice) {
                Ok(_) => break,
                Err(err) => {
                    valid_len = err.valid_up_to();
                }
            }
        }
        self.buf.truncate(valid_len);
        String::from_utf8(self.buf).unwrap_or_default()
    }
}

impl Write for BoundedPayloadWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let remaining = self.limit.saturating_sub(self.buf.len());
        if data.len() <= remaining {
            self.buf.extend_from_slice(data);
            Ok(data.len())
        } else {
            if remaining > 0
                && let Some(head) = data.get(..remaining)
            {
                self.buf.extend_from_slice(head);
            }
            self.truncated = true;
            Err(io::Error::other("payload byte budget reached"))
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Unique, deterministic element-key segment and expand-state key for a single rendered step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepRenderKeys {
    pub element_key: String,
    pub expand_key: String,
}

/// Computes unique element-key segments and expand-state keys for every `(turn_idx, step_idx)` in
/// a thread's turns. Preserves the exact `sanitize_element_key_part(tool_call_id)` and raw
/// `tool_call_id` for the first occurrence, disambiguating reused or sanitizer-colliding IDs.
pub(crate) fn compute_unique_step_keys(turns: &[ChatTurn]) -> Vec<Vec<StepRenderKeys>> {
    let mut used_element_keys = HashSet::new();
    let mut used_expand_keys = HashSet::new();
    let mut out = Vec::with_capacity(turns.len());

    for (turn_idx, turn) in turns.iter().enumerate() {
        let mut turn_keys = Vec::with_capacity(turn.steps.len());
        for (step_idx, step) in turn.steps.iter().enumerate() {
            let base_el = sanitize_element_key_part(&step.tool_call_id);
            let element_key = if used_element_keys.insert(base_el.clone()) {
                base_el
            } else {
                let mut candidate = format!("{base_el}-{turn_idx}-{step_idx}");
                let mut counter: usize = 2;
                while !used_element_keys.insert(candidate.clone()) {
                    candidate = format!("{base_el}-{turn_idx}-{step_idx}-{counter}");
                    counter = counter.saturating_add(1);
                }
                candidate
            };

            let expand_key = if used_expand_keys.insert(step.tool_call_id.clone()) {
                step.tool_call_id.clone()
            } else {
                let mut candidate = format!("{}@{turn_idx}:{step_idx}", step.tool_call_id);
                let mut counter: usize = 2;
                while !used_expand_keys.insert(candidate.clone()) {
                    candidate = format!("{}@{turn_idx}:{step_idx}:{counter}", step.tool_call_id);
                    counter = counter.saturating_add(1);
                }
                candidate
            };

            turn_keys.push(StepRenderKeys {
                element_key,
                expand_key,
            });
        }
        out.push(turn_keys);
    }
    out
}

/// Disambiguates a sanitized element key segment against `used`, preserving the exact base key
/// on first occurrence and appending `-{idx}` (or `-{idx}-{n}`) on collision.
pub(crate) fn disambiguate_element_key(
    used: &mut HashSet<String>,
    raw_id: &str,
    idx: usize,
) -> String {
    let base = sanitize_element_key_part(raw_id);
    if used.insert(base.clone()) {
        return base;
    }
    let mut candidate = format!("{base}-{idx}");
    let mut counter: usize = 2;
    while !used.insert(candidate.clone()) {
        candidate = format!("{base}-{idx}-{counter}");
        counter = counter.saturating_add(1);
    }
    candidate
}

/// Bounded in-memory preview cache with strict FIFO/LRU eviction on both decoded textures and
/// failed-preview tombstones, plus explicit full clearing across project switches.
#[derive(Debug)]
pub(crate) struct BoundedPreviewCache<V> {
    pixels: HashMap<ChatPreviewKey, V>,
    pixel_order: VecDeque<ChatPreviewKey>,
    max_pixels: usize,
    in_flight: HashSet<ChatPreviewKey>,
    failed: HashSet<ChatPreviewKey>,
    failed_order: VecDeque<ChatPreviewKey>,
    max_failed: usize,
    revision: u64,
}

impl<V> BoundedPreviewCache<V> {
    pub(crate) fn new(max_pixels: usize, max_failed: usize) -> Self {
        Self {
            pixels: HashMap::new(),
            pixel_order: VecDeque::new(),
            max_pixels: max_pixels.max(1),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            failed_order: VecDeque::new(),
            max_failed: max_failed.max(1),
            revision: 0,
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn get_pixel(&self, key: &ChatPreviewKey) -> Option<&V> {
        self.pixels.get(key)
    }

    pub(crate) fn is_failed(&self, key: &ChatPreviewKey) -> bool {
        self.failed.contains(key)
    }

    pub(crate) fn is_tracked(&self, key: &ChatPreviewKey) -> bool {
        self.pixels.contains_key(key)
            || self.in_flight.contains(key)
            || self.failed.contains(key)
    }

    pub(crate) fn mark_in_flight(&mut self, key: ChatPreviewKey) {
        self.in_flight.insert(key);
    }

    pub(crate) fn insert_pixel(&mut self, key: ChatPreviewKey, value: V) {
        let _ = self.in_flight.remove(&key);
        if self.failed.remove(&key) {
            self.failed_order.retain(|k| k != &key);
        }
        if self.pixels.contains_key(&key) {
            self.pixel_order.retain(|k| k != &key);
        }
        self.pixels.insert(key.clone(), value);
        self.pixel_order.push_back(key);
        while self.pixels.len() > self.max_pixels {
            let Some(oldest) = self.pixel_order.pop_front() else {
                break;
            };
            let _ = self.pixels.remove(&oldest);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn insert_failed(&mut self, key: ChatPreviewKey) {
        let _ = self.in_flight.remove(&key);
        if self.failed.contains(&key) {
            self.failed_order.retain(|k| k != &key);
        } else {
            self.failed.insert(key.clone());
        }
        self.failed_order.push_back(key);
        while self.failed.len() > self.max_failed {
            let Some(oldest) = self.failed_order.pop_front() else {
                break;
            };
            let _ = self.failed.remove(&oldest);
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn clear_in_flight(&mut self) {
        self.in_flight.clear();
    }

    pub(crate) fn clear_all(&mut self) {
        self.pixels.clear();
        self.pixel_order.clear();
        self.in_flight.clear();
        self.failed.clear();
        self.failed_order.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn max_pixels(&self) -> usize {
        self.max_pixels
    }

    #[cfg(test)]
    pub(crate) fn pixel_len(&self) -> usize {
        self.pixels.len()
    }

    #[cfg(test)]
    pub(crate) fn failed_len(&self) -> usize {
        self.failed.len()
    }

    #[cfg(test)]
    pub(crate) fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }
}

/// Sanitizes arbitrary IDs (such as `tool_call_id`, `thread_id`, or `skill_id`) into deterministic,
/// bounded ASCII element-key segments (`[A-Za-z0-9_-]`).
pub fn sanitize_element_key_part(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_KEY_PART_BYTES));
    for ch in raw.chars() {
        if out.len() >= MAX_KEY_PART_BYTES {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "item".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_element_key_part_handles_edge_cases() {
        assert_eq!(sanitize_element_key_part("tc-1-render-frame"), "tc-1-render-frame");
        assert_eq!(sanitize_element_key_part("a/b:c d"), "a-b-c-d");
        assert_eq!(sanitize_element_key_part(""), "item");
        assert_eq!(sanitize_element_key_part(&"x".repeat(200)).len(), MAX_KEY_PART_BYTES);
    }

    #[test]
    fn headless_payload_sanitization_strips_ephemeral_project_dir() {
        let dir = Path::new("/tmp/.tmpXYZ123/StudioQA");
        let val = json!({
            "output_path": "/tmp/.tmpXYZ123/StudioQA/.zonda/cache/qa/frame.png"
        });
        let sanitized = ChatPaneState::format_step_payload_sanitized(&val, Some(dir), true);
        assert!(sanitized.contains("<project>/.zonda/cache/qa/frame.png"));
        assert!(!sanitized.contains(".tmpXYZ123"));
    }

    #[test]
    fn extract_previews_handles_structured_content_wrapper() {
        let wrapped = json!({
            "structuredContent": {
                "deliverable_id": "deliv-1",
                "relative_path": ".zonda/cache/qa/f.png",
                "mime_type": "image/png",
                "width": 120,
                "height": 80
            }
        });
        let previews = extract_render_frame_previews(&wrapped);
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].deliverable_id.as_deref(), Some("deliv-1"));
        assert_eq!(previews[0].width, Some(120));
    }

    #[test]
    fn agent_check_is_sent_once_and_repeated_only_when_it_could_change_the_answer() {
        let mut state = ChatPaneState::new(ChatAgentProfile::ClaudeCode);
        let claude = ChatAgentProfile::ClaudeCode;
        assert_eq!(state.agent_status(claude), None);

        // First look: check, and show that a check is in flight.
        assert!(state.begin_agent_check(claude, false));
        assert_eq!(state.agent_status(claude), Some(&ChatAgentStatus::Checking));
        // A check in flight is never doubled, even when forced.
        assert!(!state.begin_agent_check(claude, false));
        assert!(!state.begin_agent_check(claude, true));

        // A ready agent is left alone unless the caller has reason to doubt it.
        state.set_agent_status(claude, ChatAgentStatus::Ready);
        assert!(!state.begin_agent_check(claude, false));
        assert_eq!(state.agent_status(claude), Some(&ChatAgentStatus::Ready));
        assert!(state.begin_agent_check(claude, true));
        assert_eq!(state.agent_status(claude), Some(&ChatAgentStatus::Checking));

        // A problem is re-checked whenever the agent is picked again: it may have been fixed.
        for problem in [
            ChatAgentStatus::NotInstalled {
                program: "claude-agent-acp".to_string(),
                package: None,
            },
            ChatAgentStatus::Failed {
                reason: "exited".to_string(),
            },
        ] {
            state.set_agent_status(claude, problem);
            assert!(state.begin_agent_check(claude, false));
        }

        // Each agent keeps its own status.
        assert_eq!(state.agent_status(ChatAgentProfile::Codex), None);
        assert!(state.begin_agent_check(ChatAgentProfile::Codex, false));

        // The mock agent ships with Zonda and is never checked.
        assert!(!state.begin_agent_check(ChatAgentProfile::Mock, true));
        assert_eq!(state.agent_status(ChatAgentProfile::Mock), None);
    }

    #[test]
    fn agent_status_survives_a_project_switch_and_bumps_the_revision() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Codex);
        let before = state.revision();
        state.set_agent_status(ChatAgentProfile::Codex, ChatAgentStatus::Ready);
        assert_ne!(state.revision(), before, "a status change must redraw the pane");

        state.reset_for_project();
        assert_eq!(
            state.agent_status(ChatAgentProfile::Codex),
            Some(&ChatAgentStatus::Ready),
            "whether an agent is installed does not depend on the open project"
        );
    }

    #[test]
    fn an_install_starts_only_where_one_is_offered_and_is_not_interrupted() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Codex);
        let codex = ChatAgentProfile::Codex;
        let missing = |package: Option<&str>| ChatAgentStatus::NotInstalled {
            program: "codex-acp".to_string(),
            package: package.map(ToOwned::to_owned),
        };

        // Nothing is known yet, a check is running, the agent works, or it is installed but
        // broken: none of these is a reason to download anything.
        assert!(!state.begin_agent_install(codex));
        for not_offered in [
            ChatAgentStatus::Checking,
            ChatAgentStatus::Ready,
            ChatAgentStatus::Failed {
                reason: "exited".to_string(),
            },
            missing(None),
        ] {
            state.set_agent_status(codex, not_offered.clone());
            assert!(!state.begin_agent_install(codex), "{not_offered:?}");
            assert_eq!(state.agent_status(codex), Some(&not_offered));
        }

        // A missing agent Zonda knows how to install, and an install worth retrying.
        for offered in [
            missing(Some("@agentclientprotocol/codex-acp@2.16.1")),
            ChatAgentStatus::NpmMissing,
            ChatAgentStatus::InstallFailed {
                reason: "network down".to_string(),
            },
        ] {
            state.set_agent_status(codex, offered);
            assert!(state.begin_agent_install(codex));
            assert_eq!(state.agent_status(codex), Some(&ChatAgentStatus::Installing));
        }

        // While it downloads, neither a second install nor a check gets in the way.
        assert!(!state.begin_agent_install(codex));
        assert!(!state.begin_agent_check(codex, true));
        assert_eq!(state.agent_status(codex), Some(&ChatAgentStatus::Installing));
    }

    #[test]
    fn every_status_has_its_own_key_and_label() {
        let statuses = [
            ChatAgentStatus::Checking,
            ChatAgentStatus::Ready,
            ChatAgentStatus::NotInstalled {
                program: "gemini".to_string(),
                package: None,
            },
            ChatAgentStatus::Failed {
                reason: "exited".to_string(),
            },
            ChatAgentStatus::Installing,
            ChatAgentStatus::NpmMissing,
            ChatAgentStatus::InstallFailed {
                reason: "network down".to_string(),
            },
        ];
        let keys: HashSet<&str> = statuses.iter().map(ChatAgentStatus::as_key_str).collect();
        let labels: HashSet<&str> = statuses.iter().map(ChatAgentStatus::label_key).collect();
        assert_eq!(keys.len(), statuses.len());
        assert_eq!(labels.len(), statuses.len());
    }

    fn empty_thread(id: &str) -> ChatThread {
        ChatThread {
            schema_version: 1,
            id: id.to_string(),
            project_dir: "/tmp/proj".to_string(),
            profile: ChatAgentProfile::Mock,
            title: None,
            preferences: ChatThreadPreferences::default(),
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
            turns: Vec::new(),
        }
    }

    fn permission_request(request_id: &str) -> ChatPermissionRequest {
        ChatPermissionRequest {
            request_id: request_id.to_string(),
            tool_call_id: "tc-1".to_string(),
            title: Some("Write notes.txt".to_string()),
            kind: Some("edit".to_string()),
            options: vec![
                ChatPermissionOption {
                    option_id: "allow".to_string(),
                    name: "Allow".to_string(),
                    kind: ChatPermissionOptionKind::AllowOnce,
                },
                ChatPermissionOption {
                    option_id: "reject".to_string(),
                    name: "Reject".to_string(),
                    kind: ChatPermissionOptionKind::RejectOnce,
                },
            ],
        }
    }

    /// The end of the turn was missed; the thread as the daemon has it tells.
    #[test]
    fn questions_go_when_the_thread_shows_that_their_turn_ended() {
        let thread_with = |status| ChatThread {
            schema_version: 1,
            id: "thread-1".to_string(),
            project_dir: "/tmp/questions".to_string(),
            profile: ChatAgentProfile::Mock,
            title: None,
            preferences: Default::default(),
            created_at: String::new(),
            updated_at: String::new(),
            turns: vec![ChatTurn {
                turn_id: "turn-1".to_string(),
                turn_index: 1,
                prompt: "go".to_string(),
                assistant_text: String::new(),
                thought_text: None,
                steps: Vec::new(),
                attachments: Vec::new(),
                status,
                stop_reason: None,
                error: None,
                started_at: String::new(),
                completed_at: None,
                snapshot_link: None,
                diff_summary: None,
            }],
        };
        let running = thread_with(ChatTurnStatus::Running);
        let ended = thread_with(ChatTurnStatus::Completed);
        let refresh = |state: &mut ChatPaneState, thread: &ChatThread, live_sequence| {
            state.refresh_active_thread(ChatThreadSnapshot {
                thread: thread.clone(),
                live_sequence,
            });
        };
        let select = |state: &mut ChatPaneState, thread: &ChatThread, live_sequence| {
            state.apply_thread_snapshot(thread.clone(), live_sequence);
        };
        for read in [&refresh as &dyn Fn(&mut _, &_, _), &select] {
            let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
            state.apply_thread_snapshot(running.clone(), Some(1));
            state.push_permission_request("thread-1", "turn-1", permission_request("perm-1"));
            state.push_permission_request("thread-2", "turn-1", permission_request("perm-2"));
            read(&mut state, &running, Some(2));
            assert!(state.current_permission().is_some(), "the agent still waits");
            read(&mut state, &ended, None);
            assert!(state.current_permission().is_none());
            assert!(state.thread_has_pending_permission("thread-2"));
        }
    }

    #[test]
    fn permission_questions_queue_per_thread_and_show_oldest_first() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        assert!(
            state.push_permission_request("thread-1", "turn-1", permission_request("perm-1")),
            "a question is kept even before its thread is on screen"
        );
        assert!(state.current_permission().is_none(), "no thread is on screen");

        state.select_loaded_thread(empty_thread("thread-1"));
        let before = state.revision();
        assert!(state.push_permission_request("thread-1", "turn-1", permission_request("perm-2")));
        assert_ne!(state.revision(), before, "a new question must redraw the pane");
        assert!(
            !state.push_permission_request("thread-1", "turn-1", permission_request("perm-2")),
            "the same question is not queued twice"
        );
        assert!(state.push_permission_request("thread-2", "turn-1", permission_request("perm-1")));

        let shown = state.current_permission().map(|p| p.request.request_id.clone());
        assert_eq!(shown.as_deref(), Some("perm-1"));
        assert!(state.take_permission("thread-1", "perm-1").is_some());
        assert!(state.take_permission("thread-1", "perm-1").is_none());
        let shown = state.current_permission().map(|p| p.request.request_id.clone());
        assert_eq!(shown.as_deref(), Some("perm-2"));

        // The other thread's question is its own, and appears when that thread is opened.
        assert!(state.take_permission("thread-1", "perm-2").is_some());
        assert!(state.current_permission().is_none());
        state.select_loaded_thread(empty_thread("thread-2"));
        assert_eq!(
            state.current_permission().map(|p| p.thread_id.as_str()),
            Some("thread-2")
        );
    }

    #[test]
    fn a_turn_that_ends_or_a_lost_daemon_leaves_no_question_open() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        state.select_loaded_thread(empty_thread("thread-1"));
        state.push_permission_request("thread-1", "turn-1", permission_request("perm-1"));
        state.push_permission_request("thread-2", "turn-7", permission_request("perm-1"));

        // A turn ending on a thread that is not on screen still closes its question.
        state.apply_agent_event(
            "thread-2",
            "turn-7",
            1,
            ChatAgentEvent::TurnFailed {
                error: "agent exited".to_string(),
            },
        );
        state.apply_agent_event(
            "thread-1",
            "turn-0",
            1,
            ChatAgentEvent::TurnCompleted {
                stop_reason: ChatStopReason::EndTurn,
            },
        );
        assert!(
            state.current_permission().is_some(),
            "another turn ending does not close this turn's question"
        );
        state.apply_agent_event(
            "thread-1",
            "turn-1",
            1,
            ChatAgentEvent::TurnCompleted {
                stop_reason: ChatStopReason::Cancelled,
            },
        );
        assert!(state.current_permission().is_none());
        state.select_loaded_thread(empty_thread("thread-2"));
        assert!(state.current_permission().is_none());

        state.push_permission_request("thread-2", "turn-8", permission_request("perm-2"));
        state.clear_permissions("thread-2", None);
        assert!(state.current_permission().is_none(), "cancelling clears the thread");

        state.push_permission_request("thread-2", "turn-9", permission_request("perm-3"));
        state.mark_disconnected(None);
        assert!(state.current_permission().is_none());

        state.push_permission_request("thread-2", "turn-9", permission_request("perm-4"));
        state.reset_for_project();
        state.select_loaded_thread(empty_thread("thread-2"));
        assert!(state.current_permission().is_none());
    }

    #[test]
    fn an_option_keeps_zondas_label_unless_two_share_a_kind() {
        let mut request = permission_request("perm-1");
        assert!(request.options.iter().all(|o| !request.uses_agent_wording(o)));

        request.options.push(ChatPermissionOption {
            option_id: "allow_edits".to_string(),
            name: "Yes, and accept edits".to_string(),
            kind: ChatPermissionOptionKind::AllowOnce,
        });
        request.options.push(ChatPermissionOption {
            option_id: "unnamed".to_string(),
            name: String::new(),
            kind: ChatPermissionOptionKind::AllowOnce,
        });
        let wording: Vec<bool> = request
            .options
            .iter()
            .map(|o| request.uses_agent_wording(o))
            .collect();
        assert_eq!(
            wording,
            [true, false, true, false],
            "shared kinds use the agent's words; an unnamed option falls back to Zonda's"
        );

        let kinds = [
            ChatPermissionOptionKind::AllowOnce,
            ChatPermissionOptionKind::AllowAlways,
            ChatPermissionOptionKind::RejectOnce,
            ChatPermissionOptionKind::RejectAlways,
        ];
        let labels: HashSet<_> = kinds.iter().map(ChatPermissionOptionKind::label_key).collect();
        let tooltips: HashSet<_> = kinds
            .iter()
            .map(ChatPermissionOptionKind::tooltip_key)
            .collect();
        assert_eq!(labels.len(), kinds.len());
        assert_eq!(tooltips.len(), kinds.len());
    }

    #[test]
    fn the_primary_answer_is_allow_once_unless_the_agent_leads_with_a_refusal() {
        let option = |id: &str, kind| ChatPermissionOption {
            option_id: id.to_string(),
            name: id.to_string(),
            kind,
        };
        let mut request = permission_request("perm-1");
        assert_eq!(request.primary_option_index(), Some(0));

        request.options = vec![
            option("always", ChatPermissionOptionKind::AllowAlways),
            option("once", ChatPermissionOptionKind::AllowOnce),
            option("no", ChatPermissionOptionKind::RejectOnce),
        ];
        assert_eq!(request.primary_option_index(), Some(1));

        request.options = vec![
            option("no", ChatPermissionOptionKind::RejectOnce),
            option("once", ChatPermissionOptionKind::AllowOnce),
        ];
        assert_eq!(
            request.primary_option_index(),
            None,
            "an agent that opens on \"no\" gets no highlighted \"yes\""
        );

        request.options = vec![option("always", ChatPermissionOptionKind::AllowAlways)];
        assert_eq!(request.primary_option_index(), None);
        request.options.clear();
        assert_eq!(request.primary_option_index(), None);
    }

    #[test]
    fn a_permission_request_from_the_daemon_decodes_with_and_without_a_title() {
        let full: ChatPermissionRequest = serde_json::from_value(serde_json::json!({
            "request_id": "perm-1",
            "tool_call_id": "tc-1",
            "title": "Write notes.txt",
            "kind": "edit",
            "options": [
                { "option_id": "allow", "name": "Allow", "kind": "allow_once" },
                { "option_id": "never", "name": "Never", "kind": "reject_always" }
            ]
        }))
        .expect("decode full request");
        assert_eq!(full.title.as_deref(), Some("Write notes.txt"));
        assert_eq!(
            full.options.last().map(|o| o.kind),
            Some(ChatPermissionOptionKind::RejectAlways)
        );

        let bare: ChatPermissionRequest = serde_json::from_value(serde_json::json!({
            "request_id": "perm-2",
            "tool_call_id": "tc-2",
            "options": [{ "option_id": "allow", "name": "Allow", "kind": "allow_once" }]
        }))
        .expect("decode request without title or kind");
        assert!(bare.title.is_none() && bare.kind.is_none());
    }

    #[test]
    fn switching_profile_updates_active_profile_even_with_loaded_thread() {
        let mut state = ChatPaneState::new(ChatAgentProfile::ClaudeCode);
        state.select_loaded_thread(ChatThread {
            schema_version: 1,
            id: "thread-1".to_string(),
            project_dir: "/tmp/proj".to_string(),
            profile: ChatAgentProfile::Mock,
            title: Some("QA".to_string()),
            preferences: ChatThreadPreferences::default(),
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
            turns: Vec::new(),
        });
        assert_eq!(state.active_profile(), ChatAgentProfile::Mock);

        state.set_selected_profile(ChatAgentProfile::GeminiCli);
        assert_eq!(state.active_profile(), ChatAgentProfile::GeminiCli);
        assert_eq!(
            state.active_thread().map(|t| t.profile),
            Some(ChatAgentProfile::GeminiCli)
        );

        state.set_selected_profile(ChatAgentProfile::Codex);
        assert_eq!(state.active_profile(), ChatAgentProfile::Codex);
    }

    #[test]
    fn mark_disconnected_transitions_running_turn_out_of_streaming() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        state.select_loaded_thread(ChatThread {
            schema_version: 1,
            id: "thread-1".to_string(),
            project_dir: "/tmp/proj".to_string(),
            profile: ChatAgentProfile::Mock,
            title: None,
            preferences: ChatThreadPreferences::default(),
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
            turns: Vec::new(),
        });
        state.begin_optimistic_turn(
            "thread-1",
            "turn-1",
            1,
            "render qa".to_string(),
            "2026-12-15T00:00:01Z".to_string(),
        );
        state.set_cancel_requested(true);
        assert!(state.is_turn_running());

        state.mark_disconnected(Some("daemon connection closed".to_string()));
        assert!(!state.is_turn_running());
        assert!(!state.cancel_requested());
        let turn = &state.active_thread().expect("active thread").turns[0];
        assert_eq!(turn.status, ChatTurnStatus::Failed);
        assert_eq!(turn.stop_reason, Some(ChatStopReason::Error));
        assert_eq!(turn.error.as_deref(), Some("daemon connection closed"));
    }

    #[test]
    fn bounded_payload_formatter_stops_early_on_large_unicode_payload() {
        let mut items = Vec::with_capacity(2_000);
        for idx in 0..2_000 {
            items.push(json!({
                "index": idx,
                "caption": "🚀 Diseño creativo español — campaña Q2 con acentos y emojis ✨",
                "blob": "x".repeat(512),
            }));
        }
        let huge = json!({ "items": items });
        let formatted = ChatPaneState::format_step_payload(&huge);
        assert!(
            formatted.len() <= MAX_FORMATTED_PAYLOAD_BYTES,
            "formatted payload exceeded cap: {} > {}",
            formatted.len(),
            MAX_FORMATTED_PAYLOAD_BYTES
        );
        assert!(formatted.ends_with("\n…"));

        // Small payloads match serde_json::to_string_pretty exactly.
        let small = json!({ "a": 1, "b": ["ok"] });
        assert_eq!(
            ChatPaneState::format_step_payload(&small),
            serde_json::to_string_pretty(&small).expect("pretty")
        );
    }

    #[test]
    fn compute_unique_step_keys_disambiguates_reused_and_colliding_tool_call_ids() {
        let make_step = |id: &str| ChatToolCallRecord {
            tool_call_id: id.to_string(),
            title: "step".to_string(),
            kind: None,
            status: ChatToolCallStatus::Completed,
            raw_input: None,
            raw_output: None,
            text_offset: None,
        };
        let long_prefix = "a".repeat(64);
        let turns = vec![
            ChatTurn {
                turn_id: "t1".to_string(),
                turn_index: 1,
                prompt: "p1".to_string(),
                assistant_text: String::new(),
                thought_text: None,
                steps: vec![
                    make_step("tc-1-render-frame"),
                    make_step("tc/1"),
                    make_step("tc:1"),
                    make_step(&format!("{long_prefix}-alpha")),
                    make_step(&format!("{long_prefix}-beta")),
                ],
                attachments: Vec::new(),
                status: ChatTurnStatus::Completed,
                stop_reason: Some(ChatStopReason::EndTurn),
                error: None,
                started_at: String::new(),
                completed_at: None,
                snapshot_link: None,
                diff_summary: None,
            },
            ChatTurn {
                turn_id: "t2".to_string(),
                turn_index: 2,
                prompt: "p2".to_string(),
                assistant_text: String::new(),
                thought_text: None,
                steps: vec![make_step("tc-1-render-frame")],
                attachments: Vec::new(),
                status: ChatTurnStatus::Completed,
                stop_reason: Some(ChatStopReason::EndTurn),
                error: None,
                started_at: String::new(),
                completed_at: None,
                snapshot_link: None,
                diff_summary: None,
            },
        ];

        let keys = compute_unique_step_keys(&turns);
        // First occurrence preserves exact deterministic key for frozen tests.
        assert_eq!(keys[0][0].element_key, "tc-1-render-frame");
        assert_eq!(keys[0][0].expand_key, "tc-1-render-frame");

        // Reused ID in turn 1 gets distinct element & expand keys.
        assert_eq!(keys[1][0].element_key, "tc-1-render-frame-1-0");
        assert_eq!(keys[1][0].expand_key, "tc-1-render-frame@1:0");

        // All element keys and expand keys across the entire thread are globally unique.
        let mut el_set = HashSet::new();
        let mut exp_set = HashSet::new();
        for turn_keys in &keys {
            for k in turn_keys {
                assert!(
                    el_set.insert(k.element_key.clone()),
                    "duplicate element_key `{}`",
                    k.element_key
                );
                assert!(
                    exp_set.insert(k.expand_key.clone()),
                    "duplicate expand_key `{}`",
                    k.expand_key
                );
            }
        }
        assert_eq!(el_set.len(), 6);
        assert_eq!(exp_set.len(), 6);
    }

    #[test]
    fn bounded_preview_cache_enforces_hard_pixel_and_failed_caps_and_clears_on_project_switch() {
        let mut cache: BoundedPreviewCache<u32> = BoundedPreviewCache::new(4, 3);
        let key = |n: u32| ChatPreviewKey {
            project_dir: PathBuf::from("/tmp/proj"),
            path_key: format!(".zonda/cache/qa/frame_{n}.png"),
            sha256: None,
        };

        for n in 0..10 {
            cache.mark_in_flight(key(n));
            cache.insert_pixel(key(n), n);
            assert!(cache.pixel_len() <= 4);
        }
        assert_eq!(cache.pixel_len(), 4);
        assert_eq!(cache.in_flight_len(), 0);
        // Oldest 0..6 evicted, newest 6..10 retained.
        for n in 0..6 {
            assert!(cache.get_pixel(&key(n)).is_none());
        }
        for n in 6..10 {
            assert_eq!(cache.get_pixel(&key(n)), Some(&n));
        }

        // Failed tombstones are also hard-capped.
        for n in 100..108 {
            cache.insert_failed(key(n));
            assert!(cache.failed_len() <= 3);
        }
        assert_eq!(cache.failed_len(), 3);
        assert!(!cache.is_failed(&key(100)));
        assert!(cache.is_failed(&key(107)));

        // Project switch clears everything cleanly.
        cache.mark_in_flight(key(200));
        cache.clear_all();
        assert_eq!(cache.pixel_len(), 0);
        assert_eq!(cache.failed_len(), 0);
        assert_eq!(cache.in_flight_len(), 0);
    }

    #[test]
    fn resolve_safe_preview_path_rejects_relative_output_path() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project_dir = tmp.path().join("proj");
        let qa_dir = project_dir.join(".zonda").join("cache").join("qa");
        fs::create_dir_all(&qa_dir).expect("mkdir qa");
        let png_path = qa_dir.join("frame.png");
        fs::write(&png_path, [137u8, 80, 78, 71]).expect("write stub");

        let rel_output_ref = RenderFramePreviewRef {
            relative_path: None,
            output_path: Some(".zonda/cache/qa/frame.png".to_string()),
            deliverable_id: None,
            composition_id: None,
            width: None,
            height: None,
            mime_type: Some("image/png".to_string()),
            sha256: None,
        };
        let err = resolve_safe_preview_path(&project_dir, &rel_output_ref)
            .expect_err("relative output_path must be rejected");
        assert!(
            matches!(err, ChatPreviewError::InvalidPath { .. }),
            "expected InvalidPath for relative output_path, got: {err:?}"
        );
    }

    #[test]
    fn chat_pane_state_and_preview_cache_mutators_monotonically_bump_revision() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        let mut prev = state.revision();
        let assert_bumped = |curr: u64, prev: &mut u64, label: &str| {
            assert!(
                curr > *prev,
                "{label} must strictly bump revision (prev={}, curr={curr})",
                *prev
            );
            *prev = curr;
        };

        state.set_selected_profile(ChatAgentProfile::ClaudeCode);
        assert_bumped(state.revision(), &mut prev, "set_selected_profile");

        state.set_preferred_thread_id(Some("thr-1".to_string()));
        assert_bumped(state.revision(), &mut prev, "set_preferred_thread_id");

        state.set_threads(vec![ChatThreadSummary {
            id: "thr-1".to_string(),
            profile: ChatAgentProfile::ClaudeCode,
            title: Some("Campaign".to_string()),
            turn_count: 0,
            created_at: "2026-12-16T00:00:00Z".to_string(),
            updated_at: "2026-12-16T00:00:00Z".to_string(),
        }]);
        assert_bumped(state.revision(), &mut prev, "set_threads");

        state.set_active_skills(vec![ActiveSkillBadge {
            id: "social-reels".to_string(),
            name: "Social Reels".to_string(),
            source: "project".to_string(),
        }]);
        assert_bumped(state.revision(), &mut prev, "set_active_skills");

        state.set_chat_error(Some("temporary error".to_string()));
        assert_bumped(state.revision(), &mut prev, "set_chat_error");

        state.set_cancel_requested(true);
        assert_bumped(state.revision(), &mut prev, "set_cancel_requested");

        state.select_loaded_thread(ChatThread {
            schema_version: 1,
            id: "thr-1".to_string(),
            project_dir: "/tmp/proj".to_string(),
            profile: ChatAgentProfile::ClaudeCode,
            title: Some("Campaign".to_string()),
            preferences: ChatThreadPreferences::default(),
            created_at: "2026-12-16T00:00:00Z".to_string(),
            updated_at: "2026-12-16T00:00:00Z".to_string(),
            turns: Vec::new(),
        });
        assert_bumped(state.revision(), &mut prev, "select_loaded_thread");

        state.begin_optimistic_turn(
            "thr-1",
            "turn-1",
            1,
            "Build reel".to_string(),
            "2026-12-16T00:00:01Z".to_string(),
        );
        assert_bumped(state.revision(), &mut prev, "begin_optimistic_turn");

        assert!(state.apply_agent_event(
            "thr-1",
            "turn-1",
            1,
            ChatAgentEvent::MessageChunk {
                text: "Working...".to_string(),
            },
        ));
        assert_bumped(state.revision(), &mut prev, "apply_agent_event");

        // Duplicate sequence is ignored and must not bump revision.
        assert!(!state.apply_agent_event(
            "thr-1",
            "turn-1",
            1,
            ChatAgentEvent::MessageChunk {
                text: "dup".to_string(),
            },
        ));
        assert_eq!(state.revision(), prev);

        let _ = state.toggle_step_expanded("tc-1");
        assert_bumped(state.revision(), &mut prev, "toggle_step_expanded");

        state.mark_disconnected(Some("offline".to_string()));
        assert_bumped(state.revision(), &mut prev, "mark_disconnected");

        state.clear_active_thread();
        assert_bumped(state.revision(), &mut prev, "clear_active_thread");

        state.reset_for_project();
        assert_bumped(state.revision(), &mut prev, "reset_for_project");

        // BoundedPreviewCache mutators monotonically bump revision.
        let mut cache: BoundedPreviewCache<u32> = BoundedPreviewCache::new(4, 2);
        let mut cprev = cache.revision();
        let k1 = ChatPreviewKey {
            project_dir: PathBuf::from("/tmp/proj"),
            path_key: ".zonda/cache/qa/1.png".to_string(),
            sha256: None,
        };
        let k2 = ChatPreviewKey {
            project_dir: PathBuf::from("/tmp/proj"),
            path_key: ".zonda/cache/qa/2.png".to_string(),
            sha256: None,
        };
        cache.insert_pixel(k1, 1);
        assert_bumped(cache.revision(), &mut cprev, "cache.insert_pixel");
        cache.insert_failed(k2);
        assert_bumped(cache.revision(), &mut cprev, "cache.insert_failed");
        cache.clear_all();
        assert_bumped(cache.revision(), &mut cprev, "cache.clear_all");
    }
    fn make_config() -> ChatSessionConfigState {
        ChatSessionConfigState {
            options: vec![
                ChatSessionConfigOption {
                    id: "model".to_string(),
                    name: "Model".to_string(),
                    description: None,
                    category: ChatSessionConfigCategory::Model,
                    mechanism: ChatSessionConfigMechanism::ConfigOption,
                    current_value: "sonnet-4".to_string(),
                    options: vec![
                        ChatSessionConfigChoice {
                            value: "sonnet-4".to_string(),
                            name: "Sonnet 4".to_string(),
                            description: None,
                            group: None,
                        },
                        ChatSessionConfigChoice {
                            value: "flash-lite".to_string(),
                            name: "Flash Lite".to_string(),
                            description: None,
                            group: None,
                        },
                    ],
                },
                ChatSessionConfigOption {
                    id: "effort".to_string(),
                    name: "Effort".to_string(),
                    description: None,
                    category: ChatSessionConfigCategory::ThoughtLevel,
                    mechanism: ChatSessionConfigMechanism::ConfigOption,
                    current_value: "high".to_string(),
                    options: vec![ChatSessionConfigChoice {
                        value: "high".to_string(),
                        name: "High".to_string(),
                        description: None,
                        group: None,
                    }],
                },
                ChatSessionConfigOption {
                    id: "mode".to_string(),
                    name: "Mode".to_string(),
                    description: None,
                    category: ChatSessionConfigCategory::Mode,
                    mechanism: ChatSessionConfigMechanism::ConfigOption,
                    current_value: "code".to_string(),
                    options: vec![
                        ChatSessionConfigChoice {
                            value: "code".to_string(),
                            name: "Code".to_string(),
                            description: None,
                            group: None,
                        },
                        ChatSessionConfigChoice {
                            value: "plan".to_string(),
                            name: "Plan".to_string(),
                            description: None,
                            group: None,
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn session_config_helpers_find_categories_and_active_config_falls_back_per_profile() {
        let config = make_config();
        assert_eq!(
            config.model_option().map(|o| o.id.as_str()),
            Some("model")
        );
        assert_eq!(
            config.effort_option().map(|o| o.id.as_str()),
            Some("effort")
        );
        assert_eq!(config.mode_option().map(|o| o.id.as_str()), Some("mode"));
        assert!(config.find_option("effort").is_some());
        assert!(config.find_option("missing").is_none());

        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        assert!(state.active_session_config().is_none());

        let before = state.revision();
        state.apply_agent_status_config(
            ChatAgentProfile::Mock,
            Some(config.clone()),
            Some(ChatPromptCapabilities {
                image: true,
                audio: false,
                embedded_context: true,
            }),
        );
        assert!(state.revision() > before);
        assert_eq!(
            state
                .active_session_config()
                .and_then(ChatSessionConfigState::model_option)
                .map(|o| o.current_value.as_str()),
            Some("sonnet-4")
        );
        let caps = state.active_prompt_capabilities();
        assert!(caps.image && caps.embedded_context && !caps.audio);

        state.apply_session_config_update(config);
        assert!(state.thread_session_config.is_some());

        state.apply_config_choice("model", "flash-lite");
        assert_eq!(
            state
                .active_session_config()
                .and_then(ChatSessionConfigState::model_option)
                .map(|o| o.current_value.as_str()),
            Some("flash-lite")
        );
        state.apply_config_choice("mode", "plan");
        assert_eq!(
            state
                .active_session_config()
                .and_then(ChatSessionConfigState::mode_option)
                .map(|o| o.current_value.as_str()),
            Some("plan")
        );
        state.set_fallback_permission_policy(ChatFallbackPermissionPolicy::AutoApprove);
        assert_eq!(
            state.active_fallback_policy(),
            ChatFallbackPermissionPolicy::AutoApprove
        );
        assert_eq!(
            state.active_preferences().fallback_permission_policy,
            ChatFallbackPermissionPolicy::AutoApprove
        );
    }

    #[test]
    fn staged_attachments_deduplicate_cap_and_allow_attachments_only_submit() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        assert!(!state.can_submit_prompt("   "));
        assert!(state.can_submit_prompt("hello"));

        let paths: Vec<PathBuf> = (0..16)
            .map(|i| PathBuf::from(format!("/tmp/manual-{i}.png")))
            .collect();
        state.stage_local_files(&paths[..2]);
        let before = state.revision();
        state.stage_local_files(&paths[..2]);
        assert_eq!(state.revision(), before, "duplicate paths do not redraw");
        assert_eq!(state.staged_attachments().len(), 2);
        state.stage_local_files(&paths[2..]);
        assert_eq!(state.staged_attachments().len(), MAX_ATTACHMENTS);

        state.stage_project_asset(ProjectAttachableAsset::SmartMedia {
            asset_id: "media-hero".to_string(),
            name: "hero.png".to_string(),
            kind_label: "Image".to_string(),
        });
        assert_eq!(state.staged_attachments().len(), MAX_ATTACHMENTS);

        let mut second = ChatPaneState::new(ChatAgentProfile::Mock);
        second.stage_project_asset(ProjectAttachableAsset::SmartMedia {
            asset_id: "media-hero".to_string(),
            name: "hero.png".to_string(),
            kind_label: "Image".to_string(),
        });
        second.stage_project_asset(ProjectAttachableAsset::SmartMedia {
            asset_id: "media-hero".to_string(),
            name: "hero.png".to_string(),
            kind_label: "Image".to_string(),
        });
        second.stage_project_asset(ProjectAttachableAsset::CopyDoc {
            doc_id: "copy-brief".to_string(),
            title: "Brief".to_string(),
            path: "docs/brief.md".to_string(),
        });
        assert_eq!(second.staged_attachments().len(), 2);
        assert_eq!(second.staged_attachments()[0].kind_tag(), "Image");
        assert_eq!(second.staged_attachments()[1].display_name(), "Brief");
        assert_eq!(second.staged_attachments()[1].kind_tag(), "copy-doc");

        assert!(second.remove_staged_attachment(0).is_some());
        assert_eq!(second.staged_attachments().len(), 1);
        assert!(second.remove_staged_attachment(99).is_none());
        assert!(second.can_submit_prompt("   "));
        second.clear_staged_attachments();
        assert!(second.staged_attachments().is_empty());
        assert!(!second.can_submit_prompt("   "));
    }

    #[test]
    fn thread_and_turn_serde_defaults_accept_legacy_json_without_new_fields() {
        let thread: ChatThread = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "thread-1",
            "project_dir": "/tmp/proj",
            "profile": "mock",
            "title": null,
            "created_at": "2026-12-15T00:00:00Z",
            "updated_at": "2026-12-15T00:00:00Z",
            "turns": [{
                "turn_id": "turn-1",
                "turn_index": 1,
                "prompt": "hello",
                "assistant_text": "hi",
                "status": "completed",
                "started_at": "2026-12-15T00:00:00Z"
            }]
        }))
        .expect("decode legacy thread");
        assert_eq!(
            thread.preferences,
            ChatThreadPreferences::default()
        );
        assert!(thread.turns[0].attachments.is_empty());
        assert_eq!(
            serde_json::from_value::<ChatFallbackPermissionPolicy>(json!("future_policy"))
                .expect("unknown policy falls back to Ask"),
            ChatFallbackPermissionPolicy::Ask
        );
        assert_eq!(
            serde_json::from_value::<ChatFallbackPermissionPolicy>(Value::Null)
                .expect("null policy falls back to Ask"),
            ChatFallbackPermissionPolicy::Ask
        );

        let config: ChatSessionConfigState = serde_json::from_value(json!({
            "options": [{
                "id": "model",
                "name": "Model",
                "category": "model",
                "mechanism": "config_option",
                "current_value": "sonnet-4",
                "options": [{ "value": "sonnet-4", "name": "Sonnet 4" }]
            }]
        }))
        .expect("decode config state");
        assert_eq!(
            config.model_option().map(|o| o.current_value.as_str()),
            Some("sonnet-4")
        );
    }


    #[test]
    fn opencode_profile_wire_and_cli_roundtrip() {
        assert_eq!(ChatAgentProfile::ALL.len(), 5);
        assert!(ChatAgentProfile::ALL.contains(&ChatAgentProfile::OpenCode));
        assert_eq!(ChatAgentProfile::OpenCode.as_str(), "opencode");
        assert_eq!(
            ChatAgentProfile::from_cli_arg("opencode"),
            Some(ChatAgentProfile::OpenCode)
        );
        assert_eq!(ChatAgentProfile::OpenCode.label_key(), "chat-agent-opencode");

        let wire = serde_json::to_string(&ChatAgentProfile::OpenCode).expect("serialize");
        assert_eq!(wire, "\"opencode\"");
        let parsed: ChatAgentProfile = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(parsed, ChatAgentProfile::OpenCode);

        let mut state = ChatPaneState::new(ChatAgentProfile::OpenCode);
        assert!(state.begin_agent_check(ChatAgentProfile::OpenCode, false));
        assert_eq!(
            state.agent_status(ChatAgentProfile::OpenCode),
            Some(&ChatAgentStatus::Checking)
        );
    }

    #[test]
    fn failed_apply_config_choice_preserves_thread_session_config() {
        let initial_config: ChatSessionConfigState = serde_json::from_value(json!({
            "options": [{
                "id": "model",
                "name": "Model",
                "category": "model",
                "mechanism": "config_option",
                "current_value": "sonnet-4",
                "options": [
                    { "value": "sonnet-4", "name": "Sonnet 4" },
                    { "value": "opus-4", "name": "Opus 4" }
                ]
            }]
        }))
        .expect("decode initial config");

        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        state.apply_session_config_update(initial_config);
        assert!(state.apply_config_choice("model", "opus-4"));
        assert_eq!(
            state
                .active_session_config()
                .and_then(|cfg| cfg.model_option())
                .map(|opt| opt.current_value.as_str()),
            Some("opus-4")
        );

        assert!(!state.apply_config_choice("unknown-option", "x"));
        assert_eq!(
            state
                .active_session_config()
                .and_then(|cfg| cfg.model_option())
                .map(|opt| opt.current_value.as_str()),
            Some("opus-4")
        );

        assert!(!state.apply_config_choice("model", "invalid-value"));
        assert_eq!(
            state
                .active_session_config()
                .and_then(|cfg| cfg.model_option())
                .map(|opt| opt.current_value.as_str()),
            Some("opus-4")
        );
    }

    #[test]
    fn pending_permission_helpers_surface_background_thread_requests() {
        let mut state = ChatPaneState::new(ChatAgentProfile::Mock);
        assert!(!state.has_pending_permissions());
        assert!(state.next_pending_permission().is_none());

        let req = ChatPermissionRequest {
            request_id: "req-1".to_string(),
            tool_call_id: "tc-1".to_string(),
            title: Some("Apply brand kit".to_string()),
            kind: None,
            options: vec![ChatPermissionOption {
                option_id: "allow".to_string(),
                name: "Allow".to_string(),
                kind: ChatPermissionOptionKind::AllowOnce,
            }],
        };
        assert!(state.push_permission_request("thread-bg", "turn-1", req));
        assert!(state.has_pending_permissions());
        assert!(state.thread_has_pending_permission("thread-bg"));
        assert!(!state.thread_has_pending_permission("thread-other"));
        assert_eq!(
            state.next_pending_permission().map(|p| p.thread_id.as_str()),
            Some("thread-bg")
        );
    }
}
