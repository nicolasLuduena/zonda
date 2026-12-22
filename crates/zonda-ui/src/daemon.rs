use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc as tokio_mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use zonda_doc::{
    AudioClip, AudioTrack, CompositionKind, DocError, ExportFormat, FontUsage, MAX_STATIC_PAGES,
    MAX_TIMED_SHAPES_PER_COMPOSITION, MissingMedia, Page, ParseLimits, Project, SmartMedia,
    Timeline, TranscriptDocument, read_bounded_file, sha256_bytes, validate_bcp47_language_tag,
    validate_identifier, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_media::{ConsolidateEntry, ExportJobProgress, RelinkOutcome};
use zonda_proto::{
    AudioSynthRequest, AudioSynthResult, CompositionDimensions, DEFAULT_MAX_PROTO_JSON_DEPTH,
    DiffOp, DocumentDiff, Transaction, TurnDiffSummary, TurnSnapshotLink, VideoGenRequest,
    VideoGenResult, apply_audio_track_clips_delta, apply_timed_shape_transitions,
    apply_track_clips_delta,
    apply_transcript_words_delta,
};
use zonda_render::{ProjectFonts, decode_png_bytes};
use zonda_time::Ticks;

use crate::brand_presets::{BrandPresetsCatalog, validate_pack_id};
use crate::chat::{
    ActiveSkillBadge, ChatAgentEvent, ChatAgentProfile, ChatAgentStatus,
    ChatFallbackPermissionPolicy, ChatListing, ChatPermissionRequest, ChatPromptCapabilities,
    ChatSessionConfigState, ChatThread, ChatThreadPreferences, ChatThreadSnapshot,
    ChatThreadSummary, UnreadableChat,
};
use crate::copy_doc_editor::SocialCopyCatalog;
use crate::external_mcp::ExternalMcpServerEntry;
use crate::skills::{SkillToggleScope, SkillsCatalog, validate_skill_id};

pub const DAEMON_PROTOCOL_VERSION: u32 = 1;
pub const DISCOVERY_FILE_NAME: &str = "daemon.json";

const DISCOVERY_MAX_BYTES: usize = 16 * 1024;
const DISCOVERY_MAX_DEPTH: usize = 16;
const MIN_TOKEN_HEX_CHARS: usize = 64;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const AUTO_SPAWN_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("document/path validation error: {0}")]
    Doc(#[from] DocError),

    #[error("I/O error at `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid UTF-8 response: {source}")]
    InvalidUtf8 {
        #[source]
        source: std::str::Utf8Error,
    },

    #[error("malformed JSON payload: {source}")]
    MalformedJson {
        #[source]
        source: serde_json::Error,
    },

    #[error("expected regular file at `{path}`")]
    NotAFile { path: PathBuf },

    #[error(
        "discovery file `{path}` has insecure permissions {mode:04o} (must be owner-only 0600)"
    )]
    InsecureDiscoveryPermissions { path: PathBuf, mode: u32 },

    #[error("invalid discovery metadata field `{field}`: {reason}")]
    InvalidDiscovery {
        field: &'static str,
        reason: &'static str,
    },

    #[error("unsupported zondad protocol_version {found} (expected {expected})")]
    UnsupportedProtocolVersion { found: u32, expected: u32 },

    #[error("could not locate zondad executable in ZONDA_DAEMON_BIN, sibling directory, or PATH")]
    DaemonBinaryNotFound,

    #[error("could not determine user home directory (HOME/USERPROFILE unset)")]
    MissingHomeDir,

    #[error("timed out waiting for auto-spawned zondad in `{runtime_dir}`")]
    StartupTimeout { runtime_dir: PathBuf },

    #[error("response payload size {actual} exceeds maximum {max} bytes")]
    PayloadTooLarge { actual: usize, max: usize },

    #[error("zondad returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("loopback transport error: {reason}")]
    Transport { reason: String },

    #[error("mirror diff application error: {reason}")]
    MirrorApply { reason: String },
}

/// Resolved directories and optional binary override used to connect to or auto-spawn `zondad`.
#[derive(Clone, Debug)]
pub struct DaemonPaths {
    pub runtime_dir: PathBuf,
    pub config_dir: PathBuf,
    pub projects_dir: PathBuf,
    pub daemon_bin_override: Option<PathBuf>,
}

impl DaemonPaths {
    /// Resolves runtime, config, and default projects directories per ADR-0002.
    pub fn resolve(
        runtime_override: Option<PathBuf>,
        config_override: Option<PathBuf>,
        projects_override: Option<PathBuf>,
    ) -> Result<Self, DaemonError> {
        let config_dir = resolve_config_dir(config_override)?;
        let runtime_dir = resolve_runtime_dir(runtime_override, &config_dir)?;
        let projects_dir = resolve_projects_dir(projects_override)?;
        Ok(Self {
            runtime_dir,
            config_dir,
            projects_dir,
            daemon_bin_override: None,
        })
    }
}

/// Runtime discovery metadata read from `<runtime_dir>/daemon.json` (`0600`, ADR-0002).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryRecord {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub protocol_version: u32,
}

impl fmt::Debug for DiscoveryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoveryRecord")
            .field("pid", &self.pid)
            .field("port", &self.port)
            .field("token", &"[REDACTED]")
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}

impl DiscoveryRecord {
    pub fn validate(&self) -> Result<(), DaemonError> {
        if self.protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(DaemonError::UnsupportedProtocolVersion {
                found: self.protocol_version,
                expected: DAEMON_PROTOCOL_VERSION,
            });
        }
        if self.pid == 0 {
            return Err(DaemonError::InvalidDiscovery {
                field: "pid",
                reason: "pid must be non-zero",
            });
        }
        if self.port == 0 {
            return Err(DaemonError::InvalidDiscovery {
                field: "port",
                reason: "port must be non-zero",
            });
        }
        if self.token.len() < MIN_TOKEN_HEX_CHARS
            || !self.token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(DaemonError::InvalidDiscovery {
                field: "token",
                reason: "token must encode at least 256 bits of hex entropy",
            });
        }
        Ok(())
    }

    /// Reads and validates `<runtime_dir>/daemon.json` with traversal, symlink, permission, and size bounds.
    pub fn read_from_dir(runtime_dir: &Path) -> Result<Self, DaemonError> {
        validate_no_traversal(runtime_dir)?;
        if let Ok(meta) = fs::symlink_metadata(runtime_dir)
            && meta.file_type().is_symlink()
        {
            return Err(DaemonError::Doc(DocError::PathTraversal {
                path: runtime_dir.to_path_buf(),
            }));
        }
        let canonical_rt = fs::canonicalize(runtime_dir).map_err(|source| DaemonError::Io {
            path: runtime_dir.to_path_buf(),
            source,
        })?;
        if !canonical_rt.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory {
                path: canonical_rt,
            }));
        }

        let discovery_path = verify_existing_child_within_root(&canonical_rt, DISCOVERY_FILE_NAME)?
            .ok_or_else(|| DaemonError::Io {
                path: canonical_rt.join(DISCOVERY_FILE_NAME),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "daemon.json not found"),
            })?;
        if !discovery_path.is_file() {
            return Err(DaemonError::NotAFile {
                path: discovery_path,
            });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&discovery_path)
                .map_err(|source| DaemonError::Io {
                    path: discovery_path.clone(),
                    source,
                })?
                .permissions()
                .mode()
                & 0o777;
            if mode & 0o077 != 0 {
                return Err(DaemonError::InsecureDiscoveryPermissions {
                    path: discovery_path,
                    mode,
                });
            }
        }

        let limits = ParseLimits {
            max_bytes: DISCOVERY_MAX_BYTES,
            max_depth: DISCOVERY_MAX_DEPTH,
        };
        let bytes = read_bounded_file(&discovery_path, limits)?;
        validate_json_depth(&bytes, limits.max_depth)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
        let record: Self =
            serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })?;
        record.validate()?;
        Ok(record)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthInfo {
    pub status: String,
    pub pid: u32,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryEntry {
    pub path: String,
    pub title: String,
    pub last_opened: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRegistry {
    pub schema_version: u32,
    pub projects: Vec<RegistryEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectInfo {
    pub project_dir: String,
    pub title: String,
    pub revision: u64,
    pub project: Project,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_media: Vec<zonda_doc::MissingMedia>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSnapshot {
    pub project_dir: String,
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub project: Project,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub copy_docs: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_media: Vec<zonda_doc::MissingMedia>,
}

/// Response returned by `POST /v1/projects/tx`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxResponse {
    pub project_dir: String,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

/// Outcome of reconciling an incoming WebSocket event against [`ReadOnlyMirror`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorSyncOutcome {
    /// Contiguous diff (`base_revision == local_revision`) applied incrementally without HTTP resync.
    Applied { revision: u64 },
    /// Revision gap or `ResyncRequired` detected; mirror re-baselined via authenticated HTTP snapshot.
    Resynced {
        expected_base_revision: u64,
        observed_base_revision: u64,
        revision: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxResult {
    pub project_dir: String,
    pub base_revision: u64,
    pub revision: u64,
    pub diff: DocumentDiff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandArgKind {
    String,
    Path,
    Bcp47Locale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandArgSpec {
    pub name: String,
    pub label_key: String,
    pub kind: CommandArgKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDescriptor {
    pub id: String,
    pub title_key: String,
    pub category_key: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    pub enabled: bool,
    pub requires_project: bool,
    #[serde(default)]
    pub args: Vec<CommandArgSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchableProject {
    pub path: String,
    pub title: String,
    pub last_opened: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRegistryResponse {
    pub schema_version: u32,
    pub active_project: Option<String>,
    pub commands: Vec<CommandDescriptor>,
    pub projects: Vec<SearchableProject>,
}

/// Origin classification of a Time Travel Snapshot in `.zonda/history.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeTravelSnapshotKind {
    Named,
    Auto,
}

/// Metadata describing one persisted Time Travel Snapshot returned by `zondad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeTravelSnapshot {
    pub snapshot_id: String,
    pub label: String,
    pub kind: TimeTravelSnapshotKind,
    pub created_at: String,
    pub revision: u64,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    pub payload_sha256: String,
}

/// Response returned by `POST /v1/projects/snapshots/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotListResponse {
    pub project_dir: String,
    pub snapshots: Vec<TimeTravelSnapshot>,
}

/// Response returned by `POST /v1/projects/snapshots/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCreateResponse {
    pub project_dir: String,
    pub snapshot: TimeTravelSnapshot,
}

/// Acknowledgement returned by `POST /v1/chats/prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPromptAck {
    pub project_dir: String,
    pub thread_id: String,
    pub turn_id: String,
    pub turn_index: u64,
}

#[derive(Debug, Serialize)]
struct SkillToggleBody {
    skill_id: String,
    enabled: bool,
    scope: SkillToggleScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SkillsWireResponse {
    #[serde(default)]
    skills: Vec<ResolvedSkillWire>,
}

#[derive(Debug, Deserialize)]
struct ResolvedSkillWire {
    skill: MarkdownSkillWire,
    source: String,
    #[serde(default)]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct MarkdownSkillWire {
    id: String,
    name: String,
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
    pub fallback_permission_policy: Option<ChatFallbackPermissionPolicy>,
    #[serde(default)]
    pub profile: Option<ChatAgentProfile>,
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
    pub session_config: ChatSessionConfigState,
    pub preferences: ChatThreadPreferences,
    pub prompt_capabilities: ChatPromptCapabilities,
}

#[derive(Debug, Serialize)]
struct ChatStartBody {
    project_dir: String,
    profile: ChatAgentProfile,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Debug, Serialize)]
struct ChatAgentStatusBody {
    project_dir: String,
    profile: ChatAgentProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatAgentWireState {
    Ready,
    NotInstalled,
    Failed,
    NpmMissing,
    InstallFailed,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatAgentStatusWireResponse {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    profile: ChatAgentProfile,
    state: ChatAgentWireState,
    program: String,
    #[serde(default)]
    package: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    agent_name: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    agent_version: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    session_config: Option<ChatSessionConfigState>,
    #[serde(default)]
    prompt_capabilities: Option<ChatPromptCapabilities>,
}

impl ChatAgentStatusWireResponse {
    fn into_status(self) -> ChatAgentStatus {
        match self.state {
            ChatAgentWireState::Ready => ChatAgentStatus::Ready,
            ChatAgentWireState::NotInstalled => ChatAgentStatus::NotInstalled {
                program: self.program,
                package: self.package,
            },
            ChatAgentWireState::Failed => ChatAgentStatus::Failed {
                reason: self.detail.unwrap_or(self.program),
            },
            ChatAgentWireState::NpmMissing => ChatAgentStatus::NpmMissing,
            ChatAgentWireState::InstallFailed => ChatAgentStatus::InstallFailed {
                reason: self.detail.unwrap_or(self.program),
            },
        }
    }

    fn into_report(
        self,
    ) -> (
        ChatAgentStatus,
        Option<ChatSessionConfigState>,
        Option<ChatPromptCapabilities>,
    ) {
        let session_config = self.session_config.clone();
        let prompt_capabilities = self.prompt_capabilities;
        (self.into_status(), session_config, prompt_capabilities)
    }
}

#[derive(Debug, Serialize)]
struct ChatThreadRefBody {
    project_dir: String,
    thread_id: String,
}

#[derive(Debug, Serialize)]
struct ChatPermissionAnswerBody {
    project_dir: String,
    thread_id: String,
    request_id: String,
    option_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatPermissionAnswerWireResponse {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    thread_id: String,
    #[allow(dead_code)]
    request_id: String,
    answered: bool,
}

/// Response returned by `GET /v1/external-mcp` (all header and env values redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpListResponse {
    pub servers: Vec<ExternalMcpServerEntry>,
}

/// Response returned by `POST /v1/external-mcp/upsert` and `POST /v1/external-mcp/toggle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpServerResponse {
    pub server: ExternalMcpServerEntry,
    pub servers: Vec<ExternalMcpServerEntry>,
}

/// Response returned by `POST /v1/external-mcp/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpDeleteResponse {
    pub deleted: String,
    pub servers: Vec<ExternalMcpServerEntry>,
}

#[derive(Serialize)]
struct ExternalMcpUpsertBody<'a> {
    server: &'a ExternalMcpServerEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    preserve_existing_secrets: bool,
}

#[derive(Serialize)]
struct ExternalMcpToggleBody<'a> {
    name: &'a str,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Serialize)]
struct ExternalMcpDeleteBody<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

/// Live workspace selection and playhead context forwarded to `zondad` with a chat prompt.
///
/// Kept local to `zonda-ui` (which must not depend on `zonda-acp`) while
/// serializing to the same wire shape as `zondad`'s prompt request `workspace_context`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceContextPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_composition_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_page_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_page_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_clip_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_range_start_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_range_end_ticks: Option<i64>,
}

#[derive(Debug, Serialize)]
struct ChatPromptBody {
    project_dir: String,
    thread_id: String,
    prompt: String,
    #[serde(default)]
    attachments: Vec<ChatAttachmentInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<ChatAgentProfile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_context: Option<WorkspaceContextPayload>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatThreadWireResponse {
    #[allow(dead_code)]
    project_dir: String,
    thread: ChatThread,
    #[serde(default)]
    live_sequence: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatThreadListWireResponse {
    #[allow(dead_code)]
    project_dir: String,
    threads: Vec<ChatThreadSummary>,
    #[serde(default)]
    unreadable: Vec<UnreadableChat>,
    #[serde(default)]
    more_unreadable: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatCancelWireResponse {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    thread_id: String,
    cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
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
        event: serde_json::Value,
    },
    /// The agent of a running turn asks whether it may run a tool.
    PermissionRequest {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        request: serde_json::Value,
    },
    /// The agent changed its session configuration options or active mode.
    ChatSessionConfigUpdated {
        project_dir: String,
        thread_id: String,
        session_config: ChatSessionConfigState,
        preferences: ChatThreadPreferences,
        prompt_capabilities: ChatPromptCapabilities,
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
    /// Daemon requested the UI to switch its active Project to `project_dir`.
    SwitchProjectRequested {
        project_dir: String,
    },
    /// Daemon notified that the ProjectRegistry (`projects.json`) changed.
    ProjectsListUpdated,
    /// Daemon notified that a completed mutating AI turn recorded its Turn Receipt.
    TurnReceiptUpdated {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        snapshot_link: TurnSnapshotLink,
        diff_summary: Box<TurnDiffSummary>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WsEventWire {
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
        event: serde_json::Value,
    },
    PermissionRequest {
        project_dir: String,
        thread_id: String,
        turn_id: String,
        request: serde_json::Value,
    },
    ChatSessionConfigUpdated {
        project_dir: String,
        thread_id: String,
        session_config: ChatSessionConfigState,
        preferences: ChatThreadPreferences,
        prompt_capabilities: ChatPromptCapabilities,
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

impl<'de> Deserialize<'de> for WsEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match WsEventWire::deserialize(deserializer)? {
            WsEventWire::Hello {
                protocol_version,
                subscribed_project,
            } => Ok(Self::Hello {
                protocol_version,
                subscribed_project,
            }),
            WsEventWire::Diff {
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
            WsEventWire::ResyncRequired {
                project_dir,
                latest_revision,
            } => Ok(Self::ResyncRequired {
                project_dir,
                latest_revision,
            }),
            WsEventWire::AgentEvent {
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
            WsEventWire::PermissionRequest {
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
            WsEventWire::ChatSessionConfigUpdated {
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
            WsEventWire::ExportJobEvent {
                project_dir,
                sequence,
                job,
            } => Ok(Self::ExportJobEvent {
                project_dir,
                sequence,
                job,
            }),
            WsEventWire::MediaJobEvent {
                project_dir,
                sequence,
                job,
            } => Ok(Self::MediaJobEvent {
                project_dir,
                sequence,
                job,
            }),
            WsEventWire::SwitchProjectRequested { project_dir } => {
                Ok(Self::SwitchProjectRequested { project_dir })
            }
            WsEventWire::ProjectsListUpdated {} => Ok(Self::ProjectsListUpdated),
            WsEventWire::TurnReceiptUpdated {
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

/// Response returned by `POST /v1/projects/media/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaStatusResponse {
    pub project_dir: String,
    pub total_media: usize,
    pub missing_media: Vec<MissingMedia>,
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

#[derive(Debug, Serialize)]
struct ImportMediaBody {
    project_dir: String,
    source_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset_file_name: Option<String>,
    is_ai_generated: bool,
}

#[derive(Debug, Serialize)]
struct RelinkMediaBody {
    project_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    search_dir: Option<String>,
    require_checksum_match: bool,
}

#[derive(Debug, Serialize)]
struct ConsolidateMediaBody {
    project_dir: String,
    media_ids: Vec<String>,
}

/// Wire snapshot of a tracked Export Job streamed by `zondad`.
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

#[derive(Debug, Serialize)]
struct ExportStartBody {
    project_dir: String,
    deliverable_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<ExportFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct ExportJobRefBody {
    project_dir: String,
    job_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportJobEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    job: ExportJobRecord,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportJobListEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    jobs: Vec<ExportJobRecord>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportCancelEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    job_id: String,
    #[allow(dead_code)]
    cancelled: bool,
    job: ExportJobRecord,
}

/// Redacted wrapper around a user-entered secret value sent to `zondad`.
/// Always prints `[REDACTED]` in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct SecretInput(String);

impl SecretInput {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretInput([REDACTED])")
    }
}

/// Masked metadata describing a stored user secret returned by `zondad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretMetadata {
    pub key: String,
    pub present: bool,
    pub masked_preview: String,
    pub updated_at: String,
}

/// Lifecycle state of a tracked asynchronous Media Job streamed by `zondad`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaJobState {
    Queued,
    Running {
        progress: f32,
    },
    Succeeded {
        asset_id: String,
        relative_path: String,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl MediaJobState {
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }
}

/// Wire snapshot of a tracked asynchronous Media Job streamed by `zondad`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobRecord {
    pub job_id: String,
    pub project_dir: String,
    pub tool_id: String,
    pub tool_kind: String,
    pub backend_kind: String,
    pub state: MediaJobState,
    pub created_at: String,
    pub updated_at: String,
}

/// Read-only summary of a discovered declarative Media Tool plugin returned by `GET /v1/plugins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaToolSummary {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub backend_kind: String,
}

#[derive(Serialize)]
struct ImageGenJobStartBody<'a> {
    project_dir: String,
    request: &'a zonda_proto::ImageGenRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaJobEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    job: MediaJobRecord,
    // Retained for `#[serde(deny_unknown_fields)]` wire compatibility with `zondad`.
    #[serde(default)]
    #[allow(dead_code)]
    video_result: Option<VideoGenResult>,
}

fn parse_media_tools_from_plugins_json(raw: &serde_json::Value) -> Vec<MediaToolSummary> {
    let Some(items) = raw.get("media_tools").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        let Some(tool) = entry.get("tool") else {
            continue;
        };
        let Some(id) = tool.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(name) = tool.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(kind) = tool.get("kind").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let backend_kind = tool
            .get("backend")
            .and_then(|b| b.get("type"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("subprocess");
        out.push(MediaToolSummary {
            id: id.to_string(),
            name: name.to_string(),
            kind: kind.to_string(),
            backend_kind: backend_kind.to_string(),
        });
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsListEnvelope {
    secrets: Vec<SecretMetadata>,
}

#[derive(Serialize)]
struct SetSecretBody {
    key: String,
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSecretEnvelope {
    #[allow(dead_code)]
    secret: SecretMetadata,
    secrets: Vec<SecretMetadata>,
}

#[derive(Serialize)]
struct SecretKeyBody {
    key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretPresenceEnvelope {
    #[allow(dead_code)]
    key: String,
    present: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteSecretEnvelope {
    #[allow(dead_code)]
    key: String,
    deleted: bool,
    secrets: Vec<SecretMetadata>,
}

#[derive(Debug, Serialize)]
struct MediaJobRefBody {
    project_dir: String,
    job_id: String,
}

#[derive(Debug, Serialize)]
struct InpaintMediaJobBody<'a> {
    project_dir: String,
    request: &'a zonda_proto::InpaintEditRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct VideoGenStartBody<'a> {
    project_dir: String,
    #[serde(flatten)]
    request: &'a VideoGenRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct MatteSegmentJobStartBody {
    project_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    composition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    foreground_hint: Option<zonda_proto::MatteForegroundHint>,
    apply_mode: zonda_proto::MatteApplyMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaJobSingleEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    job: MediaJobRecord,
    // Retained for `#[serde(deny_unknown_fields)]` wire compatibility with `zondad`.
    #[serde(default)]
    #[allow(dead_code)]
    video_result: Option<VideoGenResult>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaJobResponseEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    job: MediaJobRecord,
    // Retained for `#[serde(deny_unknown_fields)]` wire compatibility with `zondad`.
    #[serde(default)]
    #[allow(dead_code)]
    video_result: Option<VideoGenResult>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaJobListEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    jobs: Vec<MediaJobRecord>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaJobCancelEnvelope {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    job_id: String,
    #[allow(dead_code)]
    cancelled: bool,
    job: MediaJobRecord,
}

#[derive(Debug, Serialize)]
struct AudioSynthBody {
    project_dir: String,
    request: AudioSynthRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorBody {
    error: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShutdownAck {
    #[allow(dead_code)]
    status: String,
}

#[derive(Debug, Serialize)]
struct ProjectNewBody {
    name: String,
    dir: Option<String>,
    config_dir: Option<String>,
    projects_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct ProjectOpenBody {
    path: String,
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct ProjectDirBody {
    project_dir: String,
}

#[derive(Debug, Serialize)]
struct TxDispatchBody<'a> {
    project_dir: String,
    transaction: &'a Transaction,
}

#[derive(Debug, Serialize)]
struct PluginReloadBody {
    project_dir: Option<String>,
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct ApplyBrandKitBody {
    project_dir: String,
    brand_kit_id: String,
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct ApplyPlatformPresetBody {
    project_dir: String,
    composition_id: String,
    preset_id: String,
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct InstantiateCopyTemplateBody {
    project_dir: String,
    deliverable_id: String,
    template_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    copy_doc_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    overwrite_existing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct SnapshotCreateBody {
    project_dir: String,
    label: String,
}

#[derive(Debug, Serialize)]
struct SnapshotRestoreBody {
    project_dir: String,
    snapshot_id: String,
}

/// Target frame selector for snapshot-addressed `POST /v1/projects/render-frame`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum SnapshotRenderTarget {
    Page { page_index: usize },
    Tick { ticks: i64 },
}

/// Cache and matching key for a rendered snapshot frame in viewport Compare mode.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SnapshotFrameKey {
    pub snapshot_id: String,
    pub deliverable_id: String,
    pub target: SnapshotRenderTarget,
}

#[derive(Debug, Serialize)]
struct RenderFrameHttpBody {
    project_dir: String,
    deliverable_id: String,
    target: SnapshotRenderTarget,
    show_safe_zones: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RenderFrameHttpResponse {
    relative_path: String,
    width: u32,
    height: u32,
}

#[derive(Debug, Serialize)]
struct ChatUndoTurnBody {
    project_dir: String,
    thread_id: String,
    turn_id: String,
}

/// Authenticated WebSocket stream receiving [`WsEvent`] frames from `zondad`.
pub struct WsEventStream {
    inner: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl fmt::Debug for WsEventStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsEventStream").finish_non_exhaustive()
    }
}

impl WsEventStream {
    pub async fn next_event(&mut self) -> Option<Result<WsEvent, DaemonError>> {
        loop {
            let frame = self.inner.next().await?;
            match frame {
                Ok(WsMessage::Text(text)) => {
                    let bytes = text.as_bytes();
                    if bytes.len() > MAX_RESPONSE_BYTES {
                        return Some(Err(DaemonError::PayloadTooLarge {
                            actual: bytes.len(),
                            max: MAX_RESPONSE_BYTES,
                        }));
                    }
                    if let Err(err) = validate_json_depth(bytes, DEFAULT_MAX_PROTO_JSON_DEPTH) {
                        return Some(Err(DaemonError::Doc(err)));
                    }
                    let parsed = serde_json::from_str::<WsEvent>(text.as_str())
                        .map_err(|source| DaemonError::MalformedJson { source });
                    return Some(parsed);
                }
                Ok(WsMessage::Ping(payload)) => {
                    if let Err(err) = self.inner.send(WsMessage::Pong(payload)).await {
                        return Some(Err(DaemonError::Transport {
                            reason: err.to_string(),
                        }));
                    }
                }
                Ok(WsMessage::Pong(_)) | Ok(WsMessage::Frame(_)) => continue,
                Ok(WsMessage::Close(_)) => return None,
                Ok(WsMessage::Binary(_)) => {
                    return Some(Err(DaemonError::Transport {
                        reason: "unexpected binary WebSocket frame".to_string(),
                    }));
                }
                Err(err) => {
                    return Some(Err(DaemonError::Transport {
                        reason: err.to_string(),
                    }));
                }
            }
        }
    }

    pub async fn close(mut self) -> Result<(), DaemonError> {
        let _ = self.inner.close(None).await;
        Ok(())
    }
}

/// Authenticated loopback HTTP + WebSocket connection to `zondad` (ADR-0002).
#[derive(Clone)]
pub struct DaemonConnection {
    discovery: DiscoveryRecord,
}

impl fmt::Debug for DaemonConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonConnection")
            .field("discovery", &self.discovery)
            .finish()
    }
}

impl DaemonConnection {
    pub fn from_discovery(discovery: DiscoveryRecord) -> Self {
        Self { discovery }
    }

    pub fn discovery(&self) -> &DiscoveryRecord {
        &self.discovery
    }

    /// Probes the `0600` runtime discovery file; if no healthy `zondad` responds, auto-spawns
    /// `zondad` as a detached local process and waits for health (ADR-0002).
    pub async fn connect_or_spawn(paths: &DaemonPaths) -> Result<Self, DaemonError> {
        validate_no_traversal(&paths.runtime_dir)?;
        validate_no_traversal(&paths.config_dir)?;
        validate_no_traversal(&paths.projects_dir)?;
        if let Some(bin) = &paths.daemon_bin_override {
            validate_no_traversal(bin)?;
        }

        if let Some(conn) = try_connect_healthy(&paths.runtime_dir).await {
            return Ok(conn);
        }

        spawn_detached_zondad(paths)?;

        let deadline = Instant::now() + AUTO_SPAWN_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(conn) = try_connect_healthy(&paths.runtime_dir).await {
                return Ok(conn);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }

        Err(DaemonError::StartupTimeout {
            runtime_dir: paths.runtime_dir.clone(),
        })
    }

    /// Connects to an already-running healthy `zondad` without spawning one.
    pub async fn connect_existing(runtime_dir: &Path) -> Result<Self, DaemonError> {
        let record = DiscoveryRecord::read_from_dir(runtime_dir)?;
        let conn = Self::from_discovery(record);
        let health = conn.health().await?;
        if health.status != "ok" || health.protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(DaemonError::Transport {
                reason: "daemon health probe returned unexpected status or protocol_version"
                    .to_string(),
            });
        }
        Ok(conn)
    }

    pub async fn health(&self) -> Result<HealthInfo, DaemonError> {
        self.request_no_body(Method::GET, "/v1/health").await
    }

    pub async fn list_projects(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<ProjectRegistry, DaemonError> {
        let uri = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "/v1/projects?config_dir={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => "/v1/projects".to_string(),
        };
        self.request_no_body(Method::GET, &uri).await
    }

    pub async fn new_project(
        &self,
        name: &str,
        dir: Option<&Path>,
        config_dir: Option<&Path>,
        projects_dir: Option<&Path>,
    ) -> Result<ProjectInfo, DaemonError> {
        if let Some(d) = dir {
            validate_no_traversal(d)?;
        }
        if let Some(c) = config_dir {
            validate_no_traversal(c)?;
        }
        if let Some(p) = projects_dir {
            validate_no_traversal(p)?;
        }
        let body = ProjectNewBody {
            name: name.to_string(),
            dir: dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
            projects_dir: projects_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/projects/new", &body)
            .await
    }

    pub async fn open_project(
        &self,
        path: &Path,
        config_dir: Option<&Path>,
    ) -> Result<ProjectInfo, DaemonError> {
        validate_no_traversal(path)?;
        if let Some(c) = config_dir {
            validate_no_traversal(c)?;
        }
        let body = ProjectOpenBody {
            path: path.to_string_lossy().into_owned(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/projects/open", &body)
            .await
    }

    pub async fn snapshot(&self, project_dir: &Path) -> Result<ProjectSnapshot, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshot", &body)
            .await
    }

    pub async fn transcript_doc(
        &self,
        project_dir: &Path,
        transcript_id: &str,
    ) -> Result<Option<TranscriptDocument>, DaemonError> {
        validate_no_traversal(project_dir)?;
        validate_identifier(transcript_id, "transcript_id")?;
        let body = TranscriptDocBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            transcript_id: transcript_id.to_string(),
        };
        let resp: TranscriptDocResponse = self
            .request_json(Method::POST, "/v1/projects/transcript/doc", &body)
            .await?;
        if let Some(doc) = &resp.transcript {
            doc.validate()?;
        }
        Ok(resp.transcript)
    }

    pub async fn list_commands(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<CommandRegistryResponse, DaemonError> {
        let mut params = Vec::new();
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "project={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "config_dir={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        let uri = if params.is_empty() {
            "/v1/commands".to_string()
        } else {
            format!("/v1/commands?{}", params.join("&"))
        };
        self.request_no_body(Method::GET, &uri).await
    }

    pub async fn undo(&self, project_dir: &Path) -> Result<TxResult, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/undo", &body)
            .await
    }

    pub async fn redo(&self, project_dir: &Path) -> Result<TxResult, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/redo", &body)
            .await
    }

    /// Lists all persisted `.zonda/history.db` Time Travel Snapshots for `project_dir` (newest first).
    pub async fn list_time_travel_snapshots(
        &self,
        project_dir: &Path,
    ) -> Result<SnapshotListResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/list", &body)
            .await
    }

    /// Captures a named Time Travel Snapshot checkpoint in `.zonda/history.db` via `zondad`.
    pub async fn create_time_travel_snapshot(
        &self,
        project_dir: &Path,
        label: &str,
    ) -> Result<SnapshotCreateResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(err_key) = crate::time_travel::checkpoint_label_error_key(label) {
            return Err(DaemonError::MirrorApply {
                reason: err_key.to_string(),
            });
        }
        let body = SnapshotCreateBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            label: label.trim().to_string(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/create", &body)
            .await
    }

    /// Restores a `.zonda/history.db` Time Travel Snapshot atomically via `zondad`, reverting
    /// both `zonda.json` and attached `docs/*.md` Copy Docs.
    pub async fn restore_time_travel_snapshot(
        &self,
        project_dir: &Path,
        snapshot_id: &str,
    ) -> Result<TxResult, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(err_key) = crate::time_travel::snapshot_id_error_key(snapshot_id) {
            return Err(DaemonError::MirrorApply {
                reason: err_key.to_string(),
            });
        }
        let body = SnapshotRestoreBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            snapshot_id: snapshot_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/restore", &body)
            .await
    }

    /// Renders a Deliverable Page or exact timed tick from an immutable `.zonda/history.db`
    /// snapshot read-only (`POST /v1/projects/render-frame`), returning `(width, height, rgba)`.
    pub async fn render_snapshot_frame_rgba(
        &self,
        project_dir: &Path,
        deliverable_id: &str,
        target: SnapshotRenderTarget,
        snapshot_id: &str,
    ) -> Result<(u32, u32, Vec<u8>), DaemonError> {
        self.render_snapshot_frame_rgba_checked(
            project_dir,
            deliverable_id,
            target,
            snapshot_id,
            None,
        )
        .await
    }

    async fn render_snapshot_frame_rgba_checked(
        &self,
        project_dir: &Path,
        deliverable_id: &str,
        target: SnapshotRenderTarget,
        snapshot_id: &str,
        cancel: Option<SnapshotRenderCancelGuard>,
    ) -> Result<(u32, u32, Vec<u8>), DaemonError> {
        if cancel
            .as_ref()
            .is_some_and(SnapshotRenderCancelGuard::is_cancelled)
        {
            return Err(DaemonError::MirrorApply {
                reason: "snapshot render superseded".to_string(),
            });
        }
        validate_no_traversal(project_dir)?;
        if let Some(err_key) = crate::time_travel::snapshot_id_error_key(snapshot_id) {
            return Err(DaemonError::MirrorApply {
                reason: err_key.to_string(),
            });
        }
        let body = RenderFrameHttpBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: deliverable_id.to_string(),
            target,
            show_safe_zones: false,
            snapshot_id: Some(snapshot_id.to_string()),
        };
        let resp: RenderFrameHttpResponse = self
            .request_json(Method::POST, "/v1/projects/render-frame", &body)
            .await?;
        if cancel
            .as_ref()
            .is_some_and(SnapshotRenderCancelGuard::is_cancelled)
        {
            return Err(DaemonError::MirrorApply {
                reason: "snapshot render superseded before decode".to_string(),
            });
        }
        let preview_ref = crate::chat::RenderFramePreviewRef {
            relative_path: Some(resp.relative_path),
            output_path: None,
            deliverable_id: Some(deliverable_id.to_string()),
            composition_id: None,
            width: Some(resp.width),
            height: Some(resp.height),
            mime_type: Some("image/png".to_string()),
            sha256: None,
        };
        let project_dir_owned = project_dir.to_path_buf();
        let expected_width = resp.width;
        let expected_height = resp.height;
        tokio::task::spawn_blocking(move || {
            if cancel
                .as_ref()
                .is_some_and(SnapshotRenderCancelGuard::is_cancelled)
            {
                return Err(DaemonError::MirrorApply {
                    reason: "snapshot render superseded before decode".to_string(),
                });
            }
            let safe_path =
                crate::chat::resolve_safe_preview_path(&project_dir_owned, &preview_ref).map_err(
                    |err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    },
                )?;
            decode_validated_snapshot_png(&safe_path, expected_width, expected_height)
        })
        .await
        .map_err(|err| DaemonError::MirrorApply {
            reason: format!("snapshot PNG decode worker failed: {err}"),
        })?
    }

    /// Atomically undoes a mutating chat turn back to its pre-turn snapshot
    /// (`POST /v1/chats/undo-turn`).
    pub async fn undo_chat_turn(
        &self,
        project_dir: &Path,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<TxResult, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatUndoTurnBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/undo-turn", &body)
            .await
    }

    /// Dispatches a validated atomic [`Transaction`] to `zondad` via `POST /v1/projects/tx`.
    pub async fn dispatch_tx(
        &self,
        project_dir: &Path,
        transaction: &Transaction,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        transaction
            .validate()
            .map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
        let body = TxDispatchBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            transaction,
        };
        self.request_json(Method::POST, "/v1/projects/tx", &body)
            .await
    }

    async fn fetch_plugins_raw(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<serde_json::Value, DaemonError> {
        let mut params = Vec::new();
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "project={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "config_dir={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        let uri = if params.is_empty() {
            "/v1/plugins".to_string()
        } else {
            format!("/v1/plugins?{}", params.join("&"))
        };
        self.request_no_body(Method::GET, &uri).await
    }

    async fn reload_plugins_raw(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<serde_json::Value, DaemonError> {
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = PluginReloadBody {
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/reload", &body)
            .await
    }

    async fn list_plugins_bundle(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<(BrandPresetsCatalog, SocialCopyCatalog, SkillsCatalog), DaemonError> {
        let raw = self.fetch_plugins_raw(project_dir, config_dir).await?;
        let brand_presets = BrandPresetsCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        let social_copy = SocialCopyCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        let skills = SkillsCatalog::from_skills_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        Ok((brand_presets, social_copy, skills))
    }

    async fn reload_plugins_bundle(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<(BrandPresetsCatalog, SocialCopyCatalog, SkillsCatalog), DaemonError> {
        let raw = self.reload_plugins_raw(project_dir, config_dir).await?;
        let brand_presets = BrandPresetsCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        let social_copy = SocialCopyCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        let skills = SkillsCatalog::from_skills_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })?;
        Ok((brand_presets, social_copy, skills))
    }

    /// Lists user-scoped External MCP Servers via `GET /v1/external-mcp` (values redacted).
    pub async fn list_external_mcp_servers(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpListResponse, DaemonError> {
        let uri = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "/v1/external-mcp?config_dir={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => "/v1/external-mcp".to_string(),
        };
        self.request_no_body(Method::GET, &uri).await
    }

    /// Registers or updates an External MCP Server via `POST /v1/external-mcp/upsert`.
    pub async fn upsert_external_mcp_server(
        &self,
        server: &ExternalMcpServerEntry,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpServerResponse, DaemonError> {
        self.upsert_external_mcp_server_with_options(server, config_dir, false)
            .await
    }

    /// Registers or updates an External MCP Server via `POST /v1/external-mcp/upsert`, optionally
    /// preserving existing redacted headers/env entries when editing an existing server.
    pub async fn upsert_external_mcp_server_with_options(
        &self,
        server: &ExternalMcpServerEntry,
        config_dir: Option<&Path>,
        preserve_existing_secrets: bool,
    ) -> Result<ExternalMcpServerResponse, DaemonError> {
        let cfg_str = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                Some(dir.to_string_lossy().into_owned())
            }
            None => None,
        };
        let body = ExternalMcpUpsertBody {
            server,
            config_dir: cfg_str,
            preserve_existing_secrets,
        };
        self.request_json(Method::POST, "/v1/external-mcp/upsert", &body)
            .await
    }

    /// Toggles an External MCP Server's enabled state via `POST /v1/external-mcp/toggle`.
    pub async fn toggle_external_mcp_server(
        &self,
        name: &str,
        enabled: bool,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpServerResponse, DaemonError> {
        let cfg_str = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                Some(dir.to_string_lossy().into_owned())
            }
            None => None,
        };
        let body = ExternalMcpToggleBody {
            name,
            enabled,
            config_dir: cfg_str,
        };
        self.request_json(Method::POST, "/v1/external-mcp/toggle", &body)
            .await
    }

    /// Deletes an External MCP Server via `POST /v1/external-mcp/delete`.
    pub async fn delete_external_mcp_server(
        &self,
        name: &str,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpDeleteResponse, DaemonError> {
        let cfg_str = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                Some(dir.to_string_lossy().into_owned())
            }
            None => None,
        };
        let body = ExternalMcpDeleteBody {
            name,
            config_dir: cfg_str,
        };
        self.request_json(Method::POST, "/v1/external-mcp/delete", &body)
            .await
    }

    /// Discovers built-in, global, and project-local Markdown Skills via `GET /v1/skills`.
    pub async fn list_skills(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
        locale: Option<&str>,
    ) -> Result<SkillsCatalog, DaemonError> {
        let mut params = Vec::new();
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "project={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "config_dir={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(tag) = locale.map(str::trim).filter(|s| !s.is_empty()) {
            validate_bcp47_language_tag(tag)?;
            params.push(format!("locale={}", percent_encode_query_value(tag)));
        }
        let uri = if params.is_empty() {
            "/v1/skills".to_string()
        } else {
            format!("/v1/skills?{}", params.join("&"))
        };
        let raw: serde_json::Value = self.request_no_body(Method::GET, &uri).await?;
        SkillsCatalog::from_skills_json(&raw).map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Explicitly reloads Markdown Skills (and plugins) in `zondad` via `POST /v1/skills/reload`.
    pub async fn reload_skills(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<SkillsCatalog, DaemonError> {
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = PluginReloadBody {
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        let raw: serde_json::Value = self
            .request_json(Method::POST, "/v1/skills/reload", &body)
            .await?;
        SkillsCatalog::from_skills_json(&raw).map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Toggles and persists a Markdown Skill's enabled/disabled state via `POST /v1/skills/toggle`.
    pub async fn set_skill_enabled(
        &self,
        skill_id: &str,
        enabled: bool,
        scope: SkillToggleScope,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<SkillsCatalog, DaemonError> {
        validate_skill_id(skill_id).map_err(|err_key| DaemonError::MirrorApply {
            reason: err_key.to_string(),
        })?;
        if scope == SkillToggleScope::Project && project_dir.is_none() {
            return Err(DaemonError::MirrorApply {
                reason: "skills-err-no-active-project".to_string(),
            });
        }
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = SkillToggleBody {
            skill_id: skill_id.to_string(),
            enabled,
            scope,
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        let raw: serde_json::Value = self
            .request_json(Method::POST, "/v1/skills/toggle", &body)
            .await?;
        SkillsCatalog::from_skills_json(&raw).map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Discovers built-in, global, and project-local Brand Kits and Platform Presets via `GET /v1/plugins`.
    pub async fn list_plugins(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<BrandPresetsCatalog, DaemonError> {
        let raw = self.fetch_plugins_raw(project_dir, config_dir).await?;
        BrandPresetsCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Discovers built-in, global, and project-local Social Copy Helper guides and starter
    /// templates via `GET /v1/plugins`.
    pub async fn list_social_copy_catalog(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<SocialCopyCatalog, DaemonError> {
        let raw = self.fetch_plugins_raw(project_dir, config_dir).await?;
        SocialCopyCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Explicitly reloads declarative plugins in `zondad` via `POST /v1/plugins/reload`.
    pub async fn reload_plugins(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<BrandPresetsCatalog, DaemonError> {
        let raw = self.reload_plugins_raw(project_dir, config_dir).await?;
        BrandPresetsCatalog::from_plugins_json(&raw)
            .map_err(|reason| DaemonError::MirrorApply { reason })
    }

    /// Instantiates a discovered Social Copy starter template onto `deliverable_id` via
    /// `POST /v1/plugins/social-copy/instantiate` as an atomic undoable Transaction.
    pub async fn instantiate_copy_template(
        &self,
        project_dir: &Path,
        deliverable_id: &str,
        template_id: &str,
        copy_doc_id: Option<&str>,
        language: Option<&str>,
        config_dir: Option<&Path>,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        validate_identifier(deliverable_id, "deliverable_id")?;
        validate_pack_id(template_id).map_err(|reason| DaemonError::MirrorApply { reason })?;
        if let Some(doc_id) = copy_doc_id {
            validate_identifier(doc_id, "copy_doc_id")?;
        }
        let sanitized_lang = match language.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tag) => {
                validate_bcp47_language_tag(tag)?;
                Some(tag.to_string())
            }
            None => None,
        };
        let body = InstantiateCopyTemplateBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: deliverable_id.to_string(),
            template_id: template_id.to_string(),
            copy_doc_id: copy_doc_id.map(str::to_string),
            language: sanitized_lang,
            overwrite_existing: true,
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/social-copy/instantiate", &body)
            .await
    }

    /// Applies a discovered Brand Kit via `POST /v1/plugins/brand-kits/apply` as an atomic undoable Transaction.
    pub async fn apply_brand_kit(
        &self,
        project_dir: &Path,
        brand_kit_id: &str,
        config_dir: Option<&Path>,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        validate_pack_id(brand_kit_id).map_err(|reason| DaemonError::MirrorApply { reason })?;
        let body = ApplyBrandKitBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            brand_kit_id: brand_kit_id.to_string(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/brand-kits/apply", &body)
            .await
    }

    /// Applies a discovered Platform Preset to `composition_id` via `POST /v1/plugins/presets/apply`.
    pub async fn apply_platform_preset(
        &self,
        project_dir: &Path,
        composition_id: &str,
        preset_id: &str,
        config_dir: Option<&Path>,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        validate_pack_id(composition_id).map_err(|reason| DaemonError::MirrorApply { reason })?;
        validate_pack_id(preset_id).map_err(|reason| DaemonError::MirrorApply { reason })?;
        let body = ApplyPlatformPresetBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: composition_id.to_string(),
            preset_id: preset_id.to_string(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/presets/apply", &body)
            .await
    }

    /// Queries current Smart Media and Missing Media status via `POST /v1/projects/media/status`.
    pub async fn media_status(
        &self,
        project_dir: &Path,
    ) -> Result<MediaStatusResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/media/status", &body)
            .await
    }

    /// Invokes `POST /v1/projects/media/import` to ingest a local asset non-destructively.
    pub async fn import_media(
        &self,
        project_dir: &Path,
        source_path: &Path,
        media_id: Option<&str>,
        asset_file_name: Option<&str>,
        is_ai_generated: bool,
    ) -> Result<ImportMediaResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        validate_no_traversal(source_path)?;
        if !source_path.is_absolute() {
            return Err(DaemonError::Doc(DocError::PathTraversal {
                path: source_path.to_path_buf(),
            }));
        }
        let body = ImportMediaBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: source_path.to_string_lossy().into_owned(),
            media_id: media_id.map(ToOwned::to_owned),
            asset_file_name: asset_file_name.map(ToOwned::to_owned),
            is_ai_generated,
        };
        self.request_json(Method::POST, "/v1/projects/media/import", &body)
            .await
    }

    /// Invokes `POST /v1/projects/media/relink` to relink missing media assets.
    pub async fn relink_media(
        &self,
        project_dir: &Path,
        media_id: Option<&str>,
        candidate_path: Option<&Path>,
        search_dir: Option<&Path>,
        require_checksum_match: bool,
    ) -> Result<RelinkMediaResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(candidate) = candidate_path {
            validate_no_traversal(candidate)?;
            if !candidate.is_absolute() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: candidate.to_path_buf(),
                }));
            }
        }
        if let Some(dir) = search_dir {
            validate_no_traversal(dir)?;
            if !dir.is_absolute() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: dir.to_path_buf(),
                }));
            }
        }
        let body = RelinkMediaBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_id: media_id.map(ToOwned::to_owned),
            candidate_path: candidate_path.map(|p| p.to_string_lossy().into_owned()),
            search_dir: search_dir.map(|p| p.to_string_lossy().into_owned()),
            require_checksum_match,
        };
        self.request_json(Method::POST, "/v1/projects/media/relink", &body)
            .await
    }

    /// Invokes `POST /v1/projects/media/consolidate` to copy/reflink external assets into `assets/`.
    pub async fn consolidate_media(
        &self,
        project_dir: &Path,
        media_ids: &[String],
    ) -> Result<ConsolidateMediaResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ConsolidateMediaBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_ids: media_ids.to_vec(),
        };
        self.request_json(Method::POST, "/v1/projects/media/consolidate", &body)
            .await
    }

    pub async fn start_export(
        &self,
        project_dir: &Path,
        deliverable_id: &str,
        format: Option<ExportFormat>,
        output_name: Option<&str>,
    ) -> Result<ExportJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(out) = output_name {
            validate_no_traversal(Path::new(out))?;
        }
        let body = ExportStartBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: deliverable_id.to_string(),
            format,
            output_name: output_name.map(str::to_string),
        };
        let env: ExportJobEnvelope = self
            .request_json(Method::POST, "/v1/exports/start", &body)
            .await?;
        Ok(env.job)
    }

    pub async fn list_exports(
        &self,
        project_dir: &Path,
    ) -> Result<Vec<ExportJobRecord>, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        let env: ExportJobListEnvelope = self
            .request_json(Method::POST, "/v1/exports/list", &body)
            .await?;
        Ok(env.jobs)
    }

    pub async fn get_export(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<ExportJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ExportJobRefBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        let env: ExportJobEnvelope = self
            .request_json(Method::POST, "/v1/exports/get", &body)
            .await?;
        Ok(env.job)
    }

    pub async fn cancel_export(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<ExportJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ExportJobRefBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        let env: ExportCancelEnvelope = self
            .request_json(Method::POST, "/v1/exports/cancel", &body)
            .await?;
        Ok(env.job)
    }

    /// Lists masked metadata for all stored user secrets (`GET /v1/secrets`).
    pub async fn list_secrets(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<Vec<SecretMetadata>, DaemonError> {
        let path = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "/v1/secrets?config_dir={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => "/v1/secrets".to_string(),
        };
        let env: SecretsListEnvelope = self.request_no_body(Method::GET, &path).await?;
        Ok(env.secrets)
    }

    /// Saves or updates a named user secret (`POST /v1/secrets/set`) and returns masked metadata.
    pub async fn set_secret(
        &self,
        key: &str,
        value: &str,
        config_dir: Option<&Path>,
    ) -> Result<Vec<SecretMetadata>, DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = SetSecretBody {
            key: key.to_string(),
            value: value.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        let env: SetSecretEnvelope = self
            .request_json(Method::POST, "/v1/secrets/set", &body)
            .await?;
        Ok(env.secrets)
    }

    /// Checks whether a named user secret is present (`POST /v1/secrets/check`).
    pub async fn check_secret(
        &self,
        key: &str,
        config_dir: Option<&Path>,
    ) -> Result<bool, DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = SecretKeyBody {
            key: key.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        let env: SecretPresenceEnvelope = self
            .request_json(Method::POST, "/v1/secrets/check", &body)
            .await?;
        Ok(env.present)
    }

    /// Deletes a named user secret (`POST /v1/secrets/delete`), returning `(deleted, updated_list)`.
    pub async fn delete_secret(
        &self,
        key: &str,
        config_dir: Option<&Path>,
    ) -> Result<(bool, Vec<SecretMetadata>), DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let body = SecretKeyBody {
            key: key.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        let env: DeleteSecretEnvelope = self
            .request_json(Method::POST, "/v1/secrets/delete", &body)
            .await?;
        Ok((env.deleted, env.secrets))
    }

    /// Lists all tracked Media Jobs for `project_dir` (`POST /v1/media-jobs/list`).
    pub async fn list_media_jobs(
        &self,
        project_dir: &Path,
    ) -> Result<Vec<MediaJobRecord>, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        let env: MediaJobListEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/list", &body)
            .await?;
        Ok(env.jobs)
    }

    /// Starts a tracked asynchronous `inpaint_edit` Media Job (`POST /v1/media-jobs/inpaint`).
    pub async fn start_inpaint_job(
        &self,
        project_dir: &Path,
        request: &zonda_proto::InpaintEditRequest,
        config_dir: Option<&Path>,
    ) -> Result<MediaJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(cfg) = config_dir {
            validate_no_traversal(cfg)?;
        }
        let body = InpaintMediaJobBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            request,
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        let env: MediaJobEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/inpaint", &body)
            .await?;
        Ok(env.job)
    }

    /// Cancels an active Media Job (`POST /v1/media-jobs/cancel`).
    pub async fn cancel_media_job(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<MediaJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = MediaJobRefBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        let env: MediaJobCancelEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/cancel", &body)
            .await?;
        Ok(env.job)
    }

    /// Synthesizes voiceover audio via a configured `audio_synth` Media Tool
    /// (`POST /v1/media-tools/audio-synth`).
    pub async fn audio_synth(
        &self,
        project_dir: &Path,
        request: &AudioSynthRequest,
        config_dir: Option<&Path>,
    ) -> Result<AudioSynthResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        request.validate().map_err(|err| DaemonError::MirrorApply {
            reason: err.to_string(),
        })?;
        let body = AudioSynthBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            request: request.clone(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/media-tools/audio-synth", &body)
            .await
    }

    /// Starts a tracked asynchronous `matte_segment` background removal Media Job
    /// (`POST /v1/media-jobs/matte-segment`).
    pub async fn start_matte_segment_job(
        &self,
        project_dir: &Path,
        request: &zonda_proto::MatteSegmentRequest,
        config_dir: Option<&Path>,
    ) -> Result<MediaJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(cfg) = config_dir {
            validate_no_traversal(cfg)?;
        }
        request
            .validate()
            .map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
        let body = MatteSegmentJobStartBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            asset_id: request.asset_id.clone(),
            composition_id: request.composition_id.clone(),
            page_id: request.page_id.clone(),
            layer_id: request.layer_id.clone(),
            tool_id: request.tool_id.clone(),
            foreground_hint: request.foreground_hint,
            apply_mode: request.apply_mode,
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        let env: MediaJobResponseEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/matte-segment", &body)
            .await?;
        Ok(env.job)
    }

    /// Lists discovered declarative Media Tools via `GET /v1/plugins`.
    pub async fn list_media_tools(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<Vec<MediaToolSummary>, DaemonError> {
        let raw = self.fetch_plugins_raw(project_dir, config_dir).await?;
        Ok(parse_media_tools_from_plugins_json(&raw))
    }

    /// Starts a tracked asynchronous `image_gen` Media Job (`POST /v1/media-jobs/image-gen`).
    pub async fn start_image_gen(
        &self,
        project_dir: &Path,
        request: &zonda_proto::ImageGenRequest,
        config_dir: Option<&Path>,
    ) -> Result<MediaJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        request
            .validate()
            .map_err(|err| DaemonError::HttpStatus {
                status: 400,
                message: err.to_string(),
            })?;
        let body = ImageGenJobStartBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            request,
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        let env: MediaJobEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/image-gen", &body)
            .await?;
        Ok(env.job)
    }

    /// Starts a tracked asynchronous AI video generation (`video_gen`) Media Job
    /// (`POST /v1/media-jobs/video-gen`).
    pub async fn start_video_gen(
        &self,
        project_dir: &Path,
        request: &VideoGenRequest,
        config_dir: Option<&Path>,
    ) -> Result<MediaJobRecord, DaemonError> {
        validate_no_traversal(project_dir)?;
        if let Some(cfg) = config_dir {
            validate_no_traversal(cfg)?;
        }
        request.validate().map_err(|err| DaemonError::Transport {
            reason: err.to_string(),
        })?;
        let body = VideoGenStartBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            request,
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        let env: MediaJobSingleEnvelope = self
            .request_json(Method::POST, "/v1/media-jobs/video-gen", &body)
            .await?;
        Ok(env.job)
    }

    /// Queries enabled Skills via `GET /v1/skills?active_only=true`, optionally localized to `locale`.
    pub async fn list_active_skills(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
        locale: Option<&str>,
    ) -> Result<Vec<ActiveSkillBadge>, DaemonError> {
        let mut params = vec!["active_only=true".to_string()];
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "project={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
            params.push(format!(
                "config_dir={}",
                percent_encode_query_value(&dir.to_string_lossy())
            ));
        }
        if let Some(tag) = locale.map(str::trim).filter(|s| !s.is_empty()) {
            params.push(format!("locale={}", percent_encode_query_value(tag)));
        }
        let uri = format!("/v1/skills?{}", params.join("&"));
        let resp: SkillsWireResponse = self.request_no_body(Method::GET, &uri).await?;
        Ok(resp
            .skills
            .into_iter()
            .filter(|entry| entry.enabled)
            .map(|entry| ActiveSkillBadge {
                id: entry.skill.id,
                name: entry.skill.name,
                source: entry.source,
            })
            .collect())
    }

    /// Starts a new persisted ACP chat thread under `<project>/.zonda/chats/`.
    pub async fn start_chat(
        &self,
        project_dir: &Path,
        profile: ChatAgentProfile,
        thread_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<ChatThread, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatStartBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            profile,
            thread_id: thread_id.map(ToOwned::to_owned),
            title: title.map(ToOwned::to_owned),
        };
        let resp: ChatThreadWireResponse = self
            .request_json(Method::POST, "/v1/chats/start", &body)
            .await?;
        Ok(resp.thread)
    }

    /// Lists all readable `.zonda/chats/` threads for `project_dir`.
    pub async fn list_chats(
        &self,
        project_dir: &Path,
    ) -> Result<Vec<ChatThreadSummary>, DaemonError> {
        Ok(self.chat_listing(project_dir).await?.threads)
    }

    /// Lists the `.zonda/chats/` threads for `project_dir` and the files that could not be read.
    pub async fn chat_listing(&self, project_dir: &Path) -> Result<ChatListing, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ProjectDirBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        let resp: ChatThreadListWireResponse = self
            .request_json(Method::POST, "/v1/chats/list", &body)
            .await?;
        Ok(ChatListing {
            threads: resp.threads,
            unreadable: resp.unreadable,
            more_unreadable: resp.more_unreadable,
        })
    }

    /// Loads one `.zonda/chats/<thread_id>.json` thread from `zondad`.
    pub async fn get_chat(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<ChatThread, DaemonError> {
        Ok(self.chat_snapshot(project_dir, thread_id).await?.thread)
    }

    /// Loads one thread with a running turn as streamed so far, and how far that is.
    pub async fn chat_snapshot(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<ChatThreadSnapshot, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatThreadRefBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
        };
        let resp: ChatThreadWireResponse = self
            .request_json(Method::POST, "/v1/chats/get", &body)
            .await?;
        Ok(ChatThreadSnapshot {
            thread: resp.thread,
            live_sequence: resp.live_sequence,
        })
    }

    /// Submits a conversational prompt turn to `zondad` (`POST /v1/chats/prompt`).
    pub async fn send_chat_prompt(
        &self,
        project_dir: &Path,
        thread_id: &str,
        prompt: &str,
        profile: Option<ChatAgentProfile>,
    ) -> Result<ChatPromptAck, DaemonError> {
        self.send_chat_prompt_with_attachments(project_dir, thread_id, prompt, profile, Vec::new())
            .await
    }

    /// Submits a conversational prompt turn with staged attachments to `zondad`.
    pub async fn send_chat_prompt_with_attachments(
        &self,
        project_dir: &Path,
        thread_id: &str,
        prompt: &str,
        profile: Option<ChatAgentProfile>,
        attachments: Vec<ChatAttachmentInput>,
    ) -> Result<ChatPromptAck, DaemonError> {
        self.send_chat_prompt_with_context_and_attachments(
            project_dir,
            thread_id,
            prompt,
            profile,
            attachments,
            None,
        )
        .await
    }

    /// Submits a conversational prompt turn with staged attachments and live workspace selection
    /// context to `zondad`.
    pub async fn send_chat_prompt_with_context_and_attachments(
        &self,
        project_dir: &Path,
        thread_id: &str,
        prompt: &str,
        profile: Option<ChatAgentProfile>,
        attachments: Vec<ChatAttachmentInput>,
        workspace_context: Option<WorkspaceContextPayload>,
    ) -> Result<ChatPromptAck, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatPromptBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            prompt: prompt.to_string(),
            attachments,
            profile,
            workspace_context,
        };
        self.request_json(Method::POST, "/v1/chats/prompt", &body)
            .await
    }

    /// Updates a chat thread's live session config option and/or fallback permission policy
    /// via `POST /v1/chats/config`.
    pub async fn set_chat_config(
        &self,
        project_dir: &Path,
        thread_id: &str,
        config_id: Option<&str>,
        value: Option<&str>,
        fallback_permission_policy: Option<ChatFallbackPermissionPolicy>,
        profile: Option<ChatAgentProfile>,
    ) -> Result<ChatSetConfigResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatSetConfigRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            config_id: config_id.map(ToOwned::to_owned),
            value: value.map(ToOwned::to_owned),
            fallback_permission_policy,
            profile,
            program: None,
            args: None,
        };
        self.request_json(Method::POST, "/v1/chats/config", &body)
            .await
    }

    /// Asks `zondad` whether `profile` can be reached from `project_dir`
    /// (`POST /v1/chats/agent-status`). The daemon launches the agent and completes its
    /// handshake before answering, so this can take several seconds.
    pub async fn chat_agent_status(
        &self,
        project_dir: &Path,
        profile: ChatAgentProfile,
    ) -> Result<ChatAgentStatus, DaemonError> {
        let (status, _, _) = self
            .chat_agent_status_with_config(project_dir, profile)
            .await?;
        Ok(status)
    }

    /// Like [`Self::chat_agent_status`], also returning the session configuration and prompt
    /// capabilities advertised during the handshake.
    pub async fn chat_agent_status_with_config(
        &self,
        project_dir: &Path,
        profile: ChatAgentProfile,
    ) -> Result<
        (
            ChatAgentStatus,
            Option<ChatSessionConfigState>,
            Option<ChatPromptCapabilities>,
        ),
        DaemonError,
    > {
        validate_no_traversal(project_dir)?;
        let body = ChatAgentStatusBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            profile,
        };
        let resp: ChatAgentStatusWireResponse = self
            .request_json(Method::POST, "/v1/chats/agent-status", &body)
            .await?;
        Ok(resp.into_report())
    }

    /// Asks `zondad` to install `profile` into Zonda's own folder and report whether it can
    /// then be reached (`POST /v1/chats/agent-install`). The daemon answers when the download
    /// is done, which can take minutes.
    pub async fn chat_agent_install(
        &self,
        project_dir: &Path,
        profile: ChatAgentProfile,
    ) -> Result<ChatAgentStatus, DaemonError> {
        let (status, _, _) = self
            .chat_agent_install_with_config(project_dir, profile)
            .await?;
        Ok(status)
    }

    /// Like [`Self::chat_agent_install`], also returning the session configuration and prompt
    /// capabilities advertised after installation.
    pub async fn chat_agent_install_with_config(
        &self,
        project_dir: &Path,
        profile: ChatAgentProfile,
    ) -> Result<
        (
            ChatAgentStatus,
            Option<ChatSessionConfigState>,
            Option<ChatPromptCapabilities>,
        ),
        DaemonError,
    > {
        validate_no_traversal(project_dir)?;
        let body = ChatAgentStatusBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            profile,
        };
        let resp: ChatAgentStatusWireResponse = self
            .request_json(Method::POST, "/v1/chats/agent-install", &body)
            .await?;
        Ok(resp.into_report())
    }

    /// Cancels an in-flight ACP turn on `thread_id` (`POST /v1/chats/cancel`).
    pub async fn cancel_chat_turn(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<bool, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatThreadRefBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
        };
        let resp: ChatCancelWireResponse = self
            .request_json(Method::POST, "/v1/chats/cancel", &body)
            .await?;
        Ok(resp.cancelled)
    }

    /// Carries the person's answer to an agent's permission question back to it
    /// (`POST /v1/chats/permission`). `option_id` is one the question offered, or `None` to
    /// leave it unanswered. Returns false when the question was no longer open.
    pub async fn answer_chat_permission(
        &self,
        project_dir: &Path,
        thread_id: &str,
        request_id: &str,
        option_id: Option<&str>,
    ) -> Result<bool, DaemonError> {
        validate_no_traversal(project_dir)?;
        let body = ChatPermissionAnswerBody {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            request_id: request_id.to_string(),
            option_id: option_id.map(ToOwned::to_owned),
        };
        let resp: ChatPermissionAnswerWireResponse = self
            .request_json(Method::POST, "/v1/chats/permission", &body)
            .await?;
        Ok(resp.answered)
    }

    pub async fn shutdown(&self) -> Result<(), DaemonError> {
        let _: ShutdownAck = self.request_no_body(Method::POST, "/v1/shutdown").await?;
        Ok(())
    }

    pub async fn connect_ws(
        &self,
        project_dir: Option<&Path>,
    ) -> Result<WsEventStream, DaemonError> {
        let query = match project_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "?project={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => String::new(),
        };

        let (_, host_str) = connect_loopback_stream(self.discovery.port).await?;
        let url = format!("ws://{host_str}/v1/ws{query}");

        let mut request = url
            .into_client_request()
            .map_err(|err| DaemonError::Transport {
                reason: err.to_string(),
            })?;
        let host_val = host_str.parse().map_err(|_| DaemonError::Transport {
            reason: "invalid loopback Host header".to_string(),
        })?;
        let auth_val = format!("Bearer {}", self.discovery.token)
            .parse()
            .map_err(|_| DaemonError::Transport {
                reason: "invalid bearer token header".to_string(),
            })?;
        request.headers_mut().insert(HOST, host_val);
        request.headers_mut().insert(AUTHORIZATION, auth_val);

        let (ws_stream, _resp) =
            tokio_tungstenite::connect_async(request)
                .await
                .map_err(|err| DaemonError::Transport {
                    reason: format!("WebSocket connection failed: {err}"),
                })?;

        Ok(WsEventStream { inner: ws_stream })
    }

    async fn request_no_body<R: DeserializeOwned>(
        &self,
        method: Method,
        path_and_query: &str,
    ) -> Result<R, DaemonError> {
        self.send_raw(method, path_and_query, Bytes::new(), false)
            .await
    }

    async fn request_json<T: Serialize, R: DeserializeOwned>(
        &self,
        method: Method,
        path_and_query: &str,
        body: &T,
    ) -> Result<R, DaemonError> {
        let payload =
            serde_json::to_vec(body).map_err(|source| DaemonError::MalformedJson { source })?;
        self.send_raw(method, path_and_query, Bytes::from(payload), true)
            .await
    }

    async fn send_raw<R: DeserializeOwned>(
        &self,
        method: Method,
        path_and_query: &str,
        body: Bytes,
        has_json_body: bool,
    ) -> Result<R, DaemonError> {
        let (stream, host_value) = connect_loopback_stream(self.discovery.port).await?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(io)
                .await
                .map_err(|err| DaemonError::Transport {
                    reason: format!("HTTP handshake failed: {err}"),
                })?;

        tokio::spawn(async move {
            let _ = conn.await;
        });

        let auth_value = format!("Bearer {}", self.discovery.token);
        let mut builder = Request::builder()
            .method(method)
            .uri(path_and_query)
            .header(HOST, host_value)
            .header(AUTHORIZATION, auth_value);
        if has_json_body {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }

        let req = builder
            .body(Full::new(body))
            .map_err(|err| DaemonError::Transport {
                reason: format!("failed to construct HTTP request: {err}"),
            })?;

        let response = sender
            .send_request(req)
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("HTTP request failed: {err}"),
            })?;

        let status = response.status();
        let collected = Limited::new(response.into_body(), MAX_RESPONSE_BYTES)
            .collect()
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("failed to read HTTP response body: {err}"),
            })?;
        let bytes = collected.to_bytes();

        if status != StatusCode::OK {
            let message = serde_json::from_slice::<ErrorBody>(&bytes)
                .map(|e| e.error)
                .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).trim().to_string());
            return Err(DaemonError::HttpStatus {
                status: status.as_u16(),
                message,
            });
        }

        validate_json_depth(&bytes, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
        serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })
    }
}

#[derive(Serialize)]
struct TranscriptDocBody {
    project_dir: String,
    transcript_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptDocResponse {
    #[allow(dead_code)]
    project_dir: String,
    #[allow(dead_code)]
    transcript_id: String,
    #[serde(default)]
    transcript: Option<TranscriptDocument>,
}

/// Client-side read-only `zonda-doc` mirror kept in sync with `zondad` WebSocket diffs and
/// automatic HTTP full-state snapshot resync on any revision gap.
#[derive(Debug, Clone)]
pub struct ReadOnlyMirror {
    project_dir: PathBuf,
    revision: u64,
    project: Project,
    copy_docs: BTreeMap<String, String>,
    missing_media: Vec<MissingMedia>,
    transcript_docs: BTreeMap<String, TranscriptDocument>,
}

impl ReadOnlyMirror {
    pub async fn baseline(
        conn: &DaemonConnection,
        project_dir: &Path,
    ) -> Result<Self, DaemonError> {
        let snapshot = conn.snapshot(project_dir).await?;
        let canonical_dir = PathBuf::from(&snapshot.project_dir);
        let transcript_docs =
            fetch_transcript_docs_bounded(conn, &canonical_dir, &snapshot.project).await?;
        let mirror = Self {
            project_dir: canonical_dir,
            revision: snapshot.revision,
            project: snapshot.project,
            copy_docs: snapshot.copy_docs,
            missing_media: snapshot.missing_media,
            transcript_docs,
        };
        mirror.preload_fonts();
        Ok(mirror)
    }

    /// Reads the Project's font files into the process-wide font cache.
    ///
    /// Mirrors change on the bridge thread, so the UI thread finds new fonts already read and
    /// hashed.
    fn preload_fonts(&self) {
        let _ = ProjectFonts::load(&self.project_dir, &self.project);
    }

    pub fn from_parts(project_dir: PathBuf, revision: u64, project: Project) -> Self {
        Self {
            project_dir,
            revision,
            project,
            copy_docs: BTreeMap::new(),
            missing_media: Vec::new(),
            transcript_docs: BTreeMap::new(),
        }
    }

    pub fn from_parts_with_copy_docs(
        project_dir: PathBuf,
        revision: u64,
        project: Project,
        copy_docs: BTreeMap<String, String>,
    ) -> Self {
        Self {
            project_dir,
            revision,
            project,
            copy_docs,
            missing_media: Vec::new(),
            transcript_docs: BTreeMap::new(),
        }
    }

    pub fn from_parts_with_docs(
        project_dir: PathBuf,
        revision: u64,
        project: Project,
        copy_docs: BTreeMap<String, String>,
        transcript_docs: BTreeMap<String, TranscriptDocument>,
    ) -> Self {
        Self {
            project_dir,
            revision,
            project,
            copy_docs,
            missing_media: Vec::new(),
            transcript_docs,
        }
    }

    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn copy_docs(&self) -> &BTreeMap<String, String> {
        &self.copy_docs
    }

    pub fn missing_media(&self) -> &[MissingMedia] {
        &self.missing_media
    }

    pub(crate) fn set_missing_media(&mut self, missing_media: Vec<MissingMedia>) {
        self.missing_media = missing_media;
    }

    pub fn transcript_docs(&self) -> &BTreeMap<String, TranscriptDocument> {
        &self.transcript_docs
    }

    pub fn transcript_doc(&self, id: &str) -> Option<&TranscriptDocument> {
        self.transcript_docs.get(id)
    }

    /// Attempts to reconcile a committed [`TxResult`] directly in memory without an HTTP round-trip.
    ///
    /// Returns `true` when `tx` targets this project, is contiguous with `self.revision`, and
    /// applies cleanly to the local mirror.
    pub fn apply_tx_result(&mut self, tx: &TxResult) -> bool {
        let applied =
            self.try_apply_contiguous_diff(&tx.project_dir, tx.base_revision, tx.revision, &tx.diff);
        if applied {
            self.preload_fonts();
        }
        applied
    }

    fn try_apply_contiguous_diff(
        &mut self,
        project_dir: &str,
        base_revision: u64,
        revision: u64,
        diff: &DocumentDiff,
    ) -> bool {
        if Path::new(project_dir) != self.project_dir.as_path() {
            return false;
        }
        let contiguous = base_revision == self.revision
            && diff.base_revision == base_revision
            && diff.revision == revision
            && revision == base_revision.saturating_add(1)
            && diff.validate().is_ok();
        if !contiguous {
            return false;
        }
        let mut staged = self.project.clone();
        let mut staged_copy_docs = self.copy_docs.clone();
        let mut staged_transcript_docs = self.transcript_docs.clone();
        if apply_diff_ops(
            &mut staged,
            &mut staged_copy_docs,
            &mut staged_transcript_docs,
            &diff.ops,
        )
        .is_ok()
            && staged.validate().is_ok()
            && copy_docs_consistent_with_project(&staged, &staged_copy_docs)
            && transcript_docs_consistent_with_project(&staged, &staged_transcript_docs, &diff.ops)
        {
            self.project = staged;
            self.copy_docs = staged_copy_docs;
            self.transcript_docs = staged_transcript_docs;
            self.revision = revision;
            true
        } else {
            false
        }
    }

    /// Reconciles an incoming [`WsEvent`], returning `Ok(true)` if the local mirror changed.
    pub async fn reconcile_ws_event(
        &mut self,
        conn: &DaemonConnection,
        event: &WsEvent,
    ) -> Result<bool, DaemonError> {
        let changed = self
            .reconcile_ws_event_detailed(conn, event)
            .await?
            .is_some();
        if changed {
            self.preload_fonts();
        }
        Ok(changed)
    }

    /// Reconciles an incoming [`WsEvent`], distinguishing incremental diff application from
    /// authenticated HTTP full-state snapshot resyncs on revision gaps.
    pub async fn reconcile_ws_event_detailed(
        &mut self,
        conn: &DaemonConnection,
        event: &WsEvent,
    ) -> Result<Option<MirrorSyncOutcome>, DaemonError> {
        match event {
            WsEvent::Hello { .. }
            | WsEvent::AgentEvent { .. }
            | WsEvent::PermissionRequest { .. }
            | WsEvent::ChatSessionConfigUpdated { .. }
            | WsEvent::ExportJobEvent { .. }
            | WsEvent::MediaJobEvent { .. }
            | WsEvent::SwitchProjectRequested { .. }
            | WsEvent::ProjectsListUpdated
            | WsEvent::TurnReceiptUpdated { .. } => Ok(None),
            WsEvent::Diff {
                project_dir,
                base_revision,
                revision,
                diff,
            } => {
                if Path::new(project_dir) != self.project_dir.as_path() {
                    return Ok(None);
                }
                let local_revision = self.revision;
                if self.try_apply_contiguous_diff(project_dir, *base_revision, *revision, diff) {
                    return Ok(Some(MirrorSyncOutcome::Applied {
                        revision: *revision,
                    }));
                }
                let snapshot = conn.snapshot(&self.project_dir).await?;
                let transcript_docs =
                    fetch_transcript_docs_bounded(conn, &self.project_dir, &snapshot.project)
                        .await?;
                self.project = snapshot.project;
                self.copy_docs = snapshot.copy_docs;
                self.missing_media = snapshot.missing_media;
                self.transcript_docs = transcript_docs;
                self.revision = snapshot.revision;
                Ok(Some(MirrorSyncOutcome::Resynced {
                    expected_base_revision: local_revision,
                    observed_base_revision: *base_revision,
                    revision: self.revision,
                }))
            }
            WsEvent::ResyncRequired {
                project_dir,
                latest_revision,
            } => {
                if !project_dir.is_empty() && Path::new(project_dir) != self.project_dir.as_path() {
                    return Ok(None);
                }
                let local_revision = self.revision;
                let snapshot = conn.snapshot(&self.project_dir).await?;
                let transcript_docs =
                    fetch_transcript_docs_bounded(conn, &self.project_dir, &snapshot.project)
                        .await?;
                self.project = snapshot.project;
                self.copy_docs = snapshot.copy_docs;
                self.missing_media = snapshot.missing_media;
                self.transcript_docs = transcript_docs;
                self.revision = snapshot.revision;
                Ok(Some(MirrorSyncOutcome::Resynced {
                    expected_base_revision: local_revision,
                    observed_base_revision: *latest_revision,
                    revision: self.revision,
                }))
            }
        }
    }
}

/// Maximum number of transcript documents cached simultaneously inside a single [`ReadOnlyMirror`].
pub(crate) const MAX_MIRROR_TRANSCRIPT_DOCS: usize = 64;

/// Maximum cumulative JSON byte budget across all cached transcripts in a single [`ReadOnlyMirror`] (16 MiB).
pub(crate) const MAX_MIRROR_TRANSCRIPT_TOTAL_BYTES: usize = 16 * 1024 * 1024;

async fn fetch_transcript_docs_bounded(
    conn: &DaemonConnection,
    project_dir: &Path,
    project: &Project,
) -> Result<BTreeMap<String, TranscriptDocument>, DaemonError> {
    fetch_transcript_docs_with(
        project,
        MAX_MIRROR_TRANSCRIPT_DOCS,
        MAX_MIRROR_TRANSCRIPT_TOTAL_BYTES,
        |id| async move { conn.transcript_doc(project_dir, &id).await },
    )
    .await
}

async fn fetch_transcript_docs_with<F, Fut>(
    project: &Project,
    max_docs: usize,
    max_total_bytes: usize,
    mut fetcher: F,
) -> Result<BTreeMap<String, TranscriptDocument>, DaemonError>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<TranscriptDocument>, DaemonError>>,
{
    let mut docs = BTreeMap::new();
    let mut total_bytes: usize = 0;
    for (id, asset) in &project.transcripts {
        if docs.len() >= max_docs {
            break;
        }
        let asset_bytes = usize::try_from(asset.size_bytes).unwrap_or(usize::MAX);
        if total_bytes.saturating_add(asset_bytes) > max_total_bytes {
            continue;
        }
        match fetcher(id.clone()).await {
            Ok(Some(doc)) => {
                let doc_bytes = doc
                    .to_json_pretty()
                    .map(|s| s.len())
                    .unwrap_or(asset_bytes)
                    .max(asset_bytes);
                if total_bytes.saturating_add(doc_bytes) > max_total_bytes {
                    continue;
                }
                total_bytes = total_bytes.saturating_add(doc_bytes);
                docs.insert(id.clone(), doc);
            }
            Ok(None) => {}
            Err(err @ DaemonError::Transport { .. }) => return Err(err),
            Err(_) => {
                // Skip a single corrupt/unreadable transcript instead of aborting baseline/resync.
            }
        }
    }
    Ok(docs)
}

fn transcript_docs_consistent_with_project(
    project: &Project,
    transcript_docs: &BTreeMap<String, TranscriptDocument>,
    ops: &[DiffOp],
) -> bool {
    let loaded_valid = transcript_docs.iter().all(|(id, doc)| {
        project.transcripts.get(id).is_some_and(|asset| {
            doc.id == asset.id
                && doc.language == asset.language
                && doc.words.len() == asset.word_count as usize
                && doc.duration() == asset.duration
        })
    });
    if !loaded_valid {
        return false;
    }
    ops.iter().all(|op| match op {
        DiffOp::TranscriptRegistered { transcript } => {
            transcript_docs.contains_key(&transcript.id)
                || transcript_docs.len() >= MAX_MIRROR_TRANSCRIPT_DOCS
        }
        _ => true,
    })
}

fn copy_docs_consistent_with_project(
    project: &Project,
    copy_docs: &BTreeMap<String, String>,
) -> bool {
    project.deliverables.values().all(|deliverable| {
        deliverable
            .copy_docs
            .iter()
            .all(|doc| copy_docs.contains_key(&doc.path))
    })
}

fn find_static_pages_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Vec<Page>, DaemonError> {
    let comp = project
        .compositions
        .get_mut(composition_id)
        .ok_or_else(|| DaemonError::MirrorApply {
            reason: format!("composition `{composition_id}` not found"),
        })?;
    match &mut comp.body {
        CompositionKind::Static { pages } => Ok(pages),
        CompositionKind::Timed { timeline: _ } => Err(DaemonError::MirrorApply {
            reason: format!("composition `{composition_id}` is timed"),
        }),
    }
}

fn find_page_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
    page_id: &str,
) -> Result<&'a mut Page, DaemonError> {
    let pages = find_static_pages_mut(project, composition_id)?;
    pages
        .iter_mut()
        .find(|p| p.id == page_id)
        .ok_or_else(|| DaemonError::MirrorApply {
            reason: format!("page `{page_id}` not found in composition `{composition_id}`"),
        })
}

fn find_timeline_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Timeline, DaemonError> {
    let comp = project
        .compositions
        .get_mut(composition_id)
        .ok_or_else(|| DaemonError::MirrorApply {
            reason: format!("composition `{composition_id}` not found"),
        })?;
    match &mut comp.body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(DaemonError::MirrorApply {
            reason: format!("composition `{composition_id}` is static"),
        }),
    }
}

fn validate_mirror_op(op: &DiffOp) -> Result<(), DaemonError> {
    op.validate().map_err(|err| DaemonError::MirrorApply {
        reason: err.to_string(),
    })
}

fn timed_timeline<'a>(
    project: &'a Project,
    composition_id: &str,
) -> Result<&'a Timeline, DaemonError> {
    let comp =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!("composition `{composition_id}` not found"),
            })?;
    match &comp.body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(DaemonError::MirrorApply {
            reason: format!("composition `{composition_id}` is static"),
        }),
    }
}

fn find_audio_track_index_mirror(
    project: &Project,
    composition_id: &str,
    track_id: &str,
) -> Result<usize, DaemonError> {
    let tracks =
        project
            .audio_tracks
            .get(composition_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!(
                    "audio track `{track_id}` not found in composition `{composition_id}`"
                ),
            })?;
    tracks
        .iter()
        .position(|track| track.id == track_id)
        .ok_or_else(|| DaemonError::MirrorApply {
            reason: format!("audio track `{track_id}` not found in composition `{composition_id}`"),
        })
}

fn composition_has_track_id(project: &Project, composition_id: &str, track_id: &str) -> bool {
    let in_timeline = match project
        .compositions
        .get(composition_id)
        .map(|composition| &composition.body)
    {
        Some(CompositionKind::Timed { timeline }) => {
            timeline.tracks.iter().any(|track| track.id == track_id)
        }
        Some(CompositionKind::Static { pages: _ }) | None => false,
    };
    in_timeline
        || project
            .audio_tracks(composition_id)
            .iter()
            .any(|track| track.id == track_id)
}

fn composition_has_clip_id(project: &Project, composition_id: &str, clip_id: &str) -> bool {
    let in_timeline = match project
        .compositions
        .get(composition_id)
        .map(|composition| &composition.body)
    {
        Some(CompositionKind::Timed { timeline }) => timeline
            .tracks
            .iter()
            .any(|track| track.clips.iter().any(|clip| clip.id == clip_id)),
        Some(CompositionKind::Static { pages: _ }) | None => false,
    };
    in_timeline
        || project
            .audio_tracks(composition_id)
            .iter()
            .any(|track| track.clips.iter().any(|clip| clip.id == clip_id))
}

fn validate_audio_clip_mirror(
    project: &Project,
    clip: &AudioClip,
    timeline_duration: Ticks,
) -> Result<(), DaemonError> {
    let _ = clip
        .validate(&project.media, timeline_duration)
        .map_err(|err| DaemonError::MirrorApply {
            reason: err.to_string(),
        })?;
    if let Some(asset) = project.media.get(&clip.media_id)
        && let Some(media_duration) = asset.duration
    {
        let scaled = clip
            .duration
            .checked_mul_rational(clip.playback_rate)
            .map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
        let source_out =
            clip.source_in
                .checked_add(scaled)
                .map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
        if source_out > media_duration {
            return Err(DaemonError::MirrorApply {
                reason: format!(
                    "audio clip `{}` source interval exceeds media duration",
                    clip.id
                ),
            });
        }
    }
    Ok(())
}

fn validate_audio_track_mirror(
    project: &Project,
    track: &AudioTrack,
    timeline_duration: Ticks,
) -> Result<(), DaemonError> {
    track
        .validate(&project.media, timeline_duration)
        .map_err(|err| DaemonError::MirrorApply {
            reason: err.to_string(),
        })?;
    for clip in &track.clips {
        validate_audio_clip_mirror(project, clip, timeline_duration)?;
    }
    Ok(())
}

fn apply_diff_ops(
    project: &mut Project,
    copy_docs: &mut BTreeMap<String, String>,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
    ops: &[DiffOp],
) -> Result<(), DaemonError> {
    for op in ops {
        match op {
            DiffOp::CompositionCreated { composition } => {
                if project.compositions.contains_key(&composition.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{}` already exists in mirror",
                            composition.id
                        ),
                    });
                }
                project
                    .compositions
                    .insert(composition.id.clone(), composition.clone());
            }
            DiffOp::CompositionRemoved { composition_id } => {
                validate_mirror_op(op)?;
                if project
                    .deliverables
                    .values()
                    .any(|deliverable| deliverable.composition_id == *composition_id)
                {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{composition_id}` is still referenced by a deliverable in mirror"
                        ),
                    });
                }
                if project.compositions.remove(composition_id).is_none() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("composition `{composition_id}` not found in mirror"),
                    });
                }
                let _ = project.audio_tracks.remove(composition_id);
                let _ = project.timed_shapes.remove(composition_id);
                project
                    .variable_bindings
                    .retain(|binding| binding.composition_id != *composition_id);
            }
            DiffOp::DeliverableCreated { deliverable } => {
                project
                    .deliverables
                    .insert(deliverable.id.clone(), deliverable.clone());
            }
            DiffOp::DeliverableRemoved { deliverable_id } => {
                let _ = project.deliverables.remove(deliverable_id);
            }
            DiffOp::DeliverableRenamed {
                deliverable_id,
                old_name: _,
                new_name,
            } => {
                let deliv = project
                    .deliverables
                    .get_mut(deliverable_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("deliverable `{deliverable_id}` not found"),
                    })?;
                deliv.name = new_name.clone();
            }
            DiffOp::PageRenamed {
                composition_id,
                page_id,
                old_name: _,
                new_name,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                page.name = new_name.clone();
            }
            DiffOp::PageAdded {
                composition_id,
                index,
                page,
            } => {
                let pages = find_static_pages_mut(project, composition_id)?;
                if pages.len() >= MAX_STATIC_PAGES || *index > pages.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page insert index {index} out of bounds"),
                    });
                }
                if pages.iter().any(|existing| existing.id == page.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page `{}` already exists", page.id),
                    });
                }
                pages.insert(*index, page.clone());
            }
            DiffOp::PageRemoved {
                composition_id,
                index,
                page_id,
            } => {
                validate_mirror_op(op)?;
                {
                    let pages = find_static_pages_mut(project, composition_id)?;
                    if pages.len() <= 1 {
                        return Err(DaemonError::MirrorApply {
                            reason: "cannot remove final page from static composition".to_string(),
                        });
                    }
                    let Some(existing) = pages.get(*index) else {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("page remove index {index} out of bounds"),
                        });
                    };
                    if existing.id != *page_id {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("page id mismatch at index {index}"),
                        });
                    }
                    let _ = pages.remove(*index);
                }
                project.variable_bindings.retain(|binding| {
                    !(binding.composition_id == *composition_id && binding.page_id == *page_id)
                });
            }
            DiffOp::PageReordered {
                composition_id,
                page_id,
                from_index,
                to_index,
            } => {
                let pages = find_static_pages_mut(project, composition_id)?;
                if *from_index >= pages.len() || *to_index >= pages.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page reorder {from_index} -> {to_index} out of bounds"),
                    });
                }
                let Some(existing) = pages.get(*from_index) else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page reorder source {from_index} out of bounds"),
                    });
                };
                if existing.id != *page_id {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page id mismatch at reorder {from_index}"),
                    });
                }
                let moved = pages.remove(*from_index);
                pages.insert(*to_index, moved);
            }
            DiffOp::LayerAdded {
                composition_id,
                page_id,
                index,
                layer,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                if *index > page.layers.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("layer insert index {index} out of bounds"),
                    });
                }
                page.layers.insert(*index, layer.clone());
            }
            DiffOp::LayerRemoved {
                composition_id,
                page_id,
                index,
                layer_id,
            } => {
                validate_mirror_op(op)?;
                {
                    let page = find_page_mut(project, composition_id, page_id)?;
                    let Some(existing) = page.layers.get(*index) else {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("layer remove index {index} out of bounds"),
                        });
                    };
                    if existing.id != *layer_id {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("layer id mismatch at index {index}"),
                        });
                    }
                    let _ = page.layers.remove(*index);
                }
                project.variable_bindings.retain(|binding| {
                    !(binding.composition_id == *composition_id
                        && binding.page_id == *page_id
                        && binding.layer_id == *layer_id)
                });
            }
            DiffOp::LayerTransformed {
                composition_id,
                page_id,
                layer_id,
                old_transform: _,
                new_transform,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                let layer = page
                    .layers
                    .iter_mut()
                    .find(|l| l.id == *layer_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("layer `{layer_id}` not found"),
                    })?;
                layer.transform = *new_transform;
            }
            DiffOp::LayerReordered {
                composition_id,
                page_id,
                layer_id,
                from_index,
                to_index,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                if *from_index >= page.layers.len() || *to_index >= page.layers.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("layer reorder {from_index} -> {to_index} out of bounds"),
                    });
                }
                let Some(existing) = page.layers.get(*from_index) else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("layer reorder source {from_index} out of bounds"),
                    });
                };
                if existing.id != *layer_id {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("layer id mismatch at reorder {from_index}"),
                    });
                }
                let layer = page.layers.remove(*from_index);
                page.layers.insert(*to_index, layer);
            }
            DiffOp::LayerVisibilityChanged {
                composition_id,
                page_id,
                layer_id,
                old_visible: _,
                new_visible,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                let layer = page
                    .layers
                    .iter_mut()
                    .find(|l| l.id == *layer_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("layer `{layer_id}` not found"),
                    })?;
                layer.visible = *new_visible;
            }
            DiffOp::LayerLockChanged {
                composition_id,
                page_id,
                layer_id,
                old_locked: _,
                new_locked,
            } => {
                let page = find_page_mut(project, composition_id, page_id)?;
                let layer = page
                    .layers
                    .iter_mut()
                    .find(|l| l.id == *layer_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("layer `{layer_id}` not found"),
                    })?;
                layer.locked = *new_locked;
            }
            DiffOp::DocumentReplaced {
                previous: _,
                next,
                previous_copy_docs,
                next_copy_docs,
            } => {
                for (path, expected_old) in previous_copy_docs {
                    if copy_docs.get(path) != Some(expected_old) {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("copy doc `{path}` diverged before DocumentReplaced"),
                        });
                    }
                }
                for path in next_copy_docs.keys() {
                    if !previous_copy_docs.contains_key(path) && copy_docs.contains_key(path) {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "copy doc `{path}` unexpectedly exists before DocumentReplaced"
                            ),
                        });
                    }
                }
                for path in previous_copy_docs.keys() {
                    if !next_copy_docs.contains_key(path) {
                        let _ = copy_docs.remove(path);
                    }
                }
                for (path, new_content) in next_copy_docs {
                    copy_docs.insert(path.clone(), new_content.clone());
                }
                *project = (**next).clone();
            }
            DiffOp::CopyDocCreated {
                deliverable_id,
                copy_doc,
                content,
            } => {
                let path_in_use = project.deliverables.values().any(|d| {
                    d.copy_docs
                        .iter()
                        .any(|existing| existing.path == copy_doc.path)
                });
                if path_in_use || copy_docs.contains_key(&copy_doc.path) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc path `{}` already exists", copy_doc.path),
                    });
                }
                let deliv = project
                    .deliverables
                    .get_mut(deliverable_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("deliverable `{deliverable_id}` not found"),
                    })?;
                if deliv
                    .copy_docs
                    .iter()
                    .any(|existing| existing.id == copy_doc.id)
                {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc `{}` already exists", copy_doc.id),
                    });
                }
                deliv.copy_docs.push(copy_doc.clone());
                copy_docs.insert(copy_doc.path.clone(), content.clone());
            }
            DiffOp::CopyDocRemoved {
                deliverable_id,
                copy_doc_id,
                path,
            } => {
                let deliv = project
                    .deliverables
                    .get_mut(deliverable_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("deliverable `{deliverable_id}` not found"),
                    })?;
                let Some(pos) = deliv
                    .copy_docs
                    .iter()
                    .position(|existing| existing.id == *copy_doc_id)
                else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc `{copy_doc_id}` not found"),
                    });
                };
                let matches_path = deliv
                    .copy_docs
                    .get(pos)
                    .is_some_and(|existing| existing.path == *path);
                if !matches_path {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc `{copy_doc_id}` path mismatch during removal"),
                    });
                }
                let _ = deliv.copy_docs.remove(pos);
                if copy_docs.remove(path).is_none() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "copy doc `{path}` content missing in mirror during removal"
                        ),
                    });
                }
            }
            DiffOp::CompositionResized {
                composition_id,
                old_dimensions: _,
                new_dimensions,
            } => {
                let comp = project
                    .compositions
                    .get_mut(composition_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("composition `{composition_id}` not found"),
                    })?;
                match (&mut comp.body, new_dimensions) {
                    (
                        CompositionKind::Static { pages },
                        CompositionDimensions::Static { pages: new_pages },
                    ) => {
                        if pages.len() != new_pages.len() {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "composition `{composition_id}` page count mismatch during resize"
                                ),
                            });
                        }
                        for (page, new_p) in pages.iter_mut().zip(new_pages.iter()) {
                            if page.id != new_p.page_id {
                                return Err(DaemonError::MirrorApply {
                                    reason: format!(
                                        "composition `{composition_id}` page id mismatch during resize"
                                    ),
                                });
                            }
                            page.width = new_p.width;
                            page.height = new_p.height;
                        }
                    }
                    (
                        CompositionKind::Timed { timeline },
                        CompositionDimensions::Timed { width, height },
                    ) => {
                        timeline.width = *width;
                        timeline.height = *height;
                    }
                    (
                        CompositionKind::Static { pages: _ },
                        CompositionDimensions::Timed { width: _, height: _ },
                    )
                    | (
                        CompositionKind::Timed { timeline: _ },
                        CompositionDimensions::Static { pages: _ },
                    ) => {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` kind mismatch during resize"
                            ),
                        });
                    }
                }
            }
            DiffOp::ProjectExtUpdated {
                namespace,
                old_value: _,
                new_value,
            } => match new_value {
                Some(val) => {
                    project.ext.insert(namespace.clone(), val.clone());
                }
                None => {
                    let _ = project.ext.remove(namespace);
                }
            },
            DiffOp::VariableDefined { variable } => {
                if project.variables.contains_key(&variable.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("variable `{}` already exists in mirror", variable.id),
                    });
                }
                project
                    .variables
                    .insert(variable.id.clone(), variable.clone());
            }
            DiffOp::VariableRemoved { variable_id } => {
                validate_mirror_op(op)?;
                if project.variables.remove(variable_id).is_none() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("variable `{variable_id}` not found"),
                    });
                }
                project
                    .variable_bindings
                    .retain(|binding| binding.variable_id != *variable_id);
                for shapes in project.timed_shapes.values_mut() {
                    for shape in shapes {
                        if shape.fill_variable.as_ref() == Some(variable_id) {
                            shape.fill_variable = None;
                        }
                        if shape.stroke_variable.as_ref() == Some(variable_id) {
                            shape.stroke_variable = None;
                        }
                    }
                }
            }
            DiffOp::VariableUpdated {
                variable_id,
                old_value,
                new_value,
                old_ext,
                new_ext,
            } => {
                let existing = project.variables.get_mut(variable_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!("variable `{variable_id}` not found"),
                    }
                })?;
                if existing.value != *old_value || existing.ext != *old_ext {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("variable `{variable_id}` state diverged in mirror"),
                    });
                }
                existing.value = new_value.clone();
                existing.ext = new_ext.clone();
            }
            DiffOp::LayerVariableBound {
                composition_id,
                page_id,
                layer_id,
                property,
                old_variable_id,
                new_variable_id,
            } => {
                let current = project.layer_binding(composition_id, page_id, layer_id, *property);
                if current != old_variable_id.as_ref() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "layer variable binding `{composition_id}/{page_id}/{layer_id}:{property}` diverged in mirror"
                        ),
                    });
                }
                let _ = project.set_layer_binding(
                    composition_id.clone(),
                    page_id.clone(),
                    layer_id.clone(),
                    *property,
                    new_variable_id.clone(),
                );
            }
            DiffOp::CopyDocUpdated {
                path,
                old_content,
                new_content,
            } => {
                if copy_docs.get(path) != old_content.as_ref() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc `{path}` content diverged from mirror"),
                    });
                }
                match new_content {
                    Some(content) => {
                        copy_docs.insert(path.clone(), content.clone());
                    }
                    None => {
                        let _ = copy_docs.remove(path);
                    }
                }
            }
            DiffOp::TranscriptRegistered { transcript } => {
                project
                    .transcripts
                    .insert(transcript.id.clone(), transcript.clone());
            }
            DiffOp::TranscriptRemoved { transcript_id } => {
                let _ = project.transcripts.remove(transcript_id);
                let _ = transcript_docs.remove(transcript_id);
            }
            DiffOp::TranscriptDocsUpdated { updates } => {
                op.validate().map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
                let mut staged = Vec::with_capacity(updates.len());
                for (transcript_id, delta) in updates {
                    let next_doc = delta.apply(transcript_docs.get(transcript_id)).map_err(
                        |err| DaemonError::MirrorApply {
                            reason: format!(
                                "transcript `{transcript_id}` document diverged in mirror: {err}"
                            ),
                        },
                    )?;
                    staged.push((transcript_id.clone(), next_doc));
                }
                for (transcript_id, next_doc) in staged {
                    match next_doc {
                        Some(doc) => {
                            transcript_docs.insert(transcript_id, doc);
                        }
                        None => {
                            let _ = transcript_docs.remove(&transcript_id);
                        }
                    }
                }
            }
            DiffOp::TrackAdded {
                composition_id,
                index,
                track,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                if *index > timeline.tracks.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track insert index {index} out of bounds"),
                    });
                }
                timeline.tracks.insert(*index, track.clone());
            }
            DiffOp::TrackRemoved {
                composition_id,
                index,
                track_id,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                let Some(existing) = timeline.tracks.get(*index) else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track remove index {index} out of bounds"),
                    });
                };
                if existing.id != *track_id {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track id mismatch at index {index}"),
                    });
                }
                let _ = timeline.tracks.remove(*index);
            }
            DiffOp::ClipTrimmed {
                composition_id,
                track_id,
                clip_id,
                old_timeline_in,
                old_duration,
                old_source_in,
                new_timeline_in,
                new_duration,
                new_source_in,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == *clip_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` not found"),
                    })?;
                if clip.timeline_in != *old_timeline_in
                    || clip.duration != *old_duration
                    || clip.source_in != *old_source_in
                {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` timing diverged in mirror"),
                    });
                }
                clip.timeline_in = *new_timeline_in;
                clip.duration = *new_duration;
                clip.source_in = *new_source_in;
            }
            DiffOp::ClipSplit {
                composition_id,
                track_id,
                clip_id,
                clip_index,
                old_duration,
                left_duration,
                right_clip,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                let clip =
                    track
                        .clips
                        .get_mut(*clip_index)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("clip split index {clip_index} out of bounds"),
                        })?;
                if clip.id != *clip_id || clip.duration != *old_duration {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` diverged in mirror during split"),
                    });
                }
                clip.duration = *left_duration;
                track
                    .clips
                    .insert(clip_index.saturating_add(1), right_clip.clone());
            }
            DiffOp::ClipSplitReverted {
                composition_id,
                track_id,
                clip_id,
                clip_index,
                left_duration,
                restored_duration,
                right_clip_id,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                let right_index = clip_index.saturating_add(1);
                let left_ok = track
                    .clips
                    .get(*clip_index)
                    .is_some_and(|c| c.id == *clip_id && c.duration == *left_duration);
                let right_ok = track
                    .clips
                    .get(right_index)
                    .is_some_and(|c| c.id == *right_clip_id);
                if !left_ok || !right_ok {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "split clip pair `{clip_id}`/`{right_clip_id}` diverged in mirror"
                        ),
                    });
                }
                let _ = track.clips.remove(right_index);
                if let Some(left) = track.clips.get_mut(*clip_index) {
                    left.duration = *restored_duration;
                }
            }
            DiffOp::ClipMoved {
                composition_id,
                from_track_id,
                from_index,
                to_track_id,
                to_index,
                clip_id,
                old_timeline_in,
                new_timeline_in,
            } => {
                let timeline = find_timeline_mut(project, composition_id)?;
                let from_track_idx = timeline
                    .tracks
                    .iter()
                    .position(|t| t.id == *from_track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("source track `{from_track_id}` not found"),
                    })?;
                let to_track_idx = timeline
                    .tracks
                    .iter()
                    .position(|t| t.id == *to_track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("target track `{to_track_id}` not found"),
                    })?;
                let target_len_after_remove = {
                    let to_track = timeline.tracks.get(to_track_idx).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!("target track `{to_track_id}` not found"),
                        }
                    })?;
                    if from_track_idx == to_track_idx {
                        to_track.clips.len().saturating_sub(1)
                    } else {
                        to_track.clips.len()
                    }
                };
                if *to_index > target_len_after_remove {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip move target index {to_index} out of bounds"),
                    });
                }
                let mut clip = {
                    let from_track = timeline.tracks.get_mut(from_track_idx).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!("source track `{from_track_id}` not found"),
                        }
                    })?;
                    let existing = from_track.clips.get(*from_index).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!("clip move source index {from_index} out of bounds"),
                        }
                    })?;
                    if existing.id != *clip_id || existing.timeline_in != *old_timeline_in {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("clip `{clip_id}` diverged in mirror during move"),
                        });
                    }
                    from_track.clips.remove(*from_index)
                };
                clip.timeline_in = *new_timeline_in;
                let to_track = timeline.tracks.get_mut(to_track_idx).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!("target track `{to_track_id}` not found"),
                    }
                })?;
                to_track.clips.insert(*to_index, clip);
            }
            DiffOp::TimelineRippleApplied {
                composition_id,
                removed_range: _,
                track_transitions,
                audio_track_transitions,
                timed_shape_transitions,
            } => {
                // Pre-validate timeline, audio track, and timed shape targets before mutating the mirror.
                let mut track_indices = Vec::with_capacity(track_transitions.len());
                {
                    let timeline = find_timeline_mut(project, composition_id)?;
                    for transition in track_transitions {
                        let track_idx = timeline
                            .tracks
                            .iter()
                            .position(|t| t.id == transition.track_id)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", transition.track_id),
                            })?;
                        let track = timeline.tracks.get(track_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", transition.track_id),
                            }
                        })?;
                        if track.clips != transition.old_clips {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "track `{}` clips diverged in mirror during ripple",
                                    transition.track_id
                                ),
                            });
                        }
                        track_indices.push(track_idx);
                    }
                }

                let mut audio_track_indices = Vec::with_capacity(audio_track_transitions.len());
                if !audio_track_transitions.is_empty() {
                    let audio_tracks = project.audio_tracks.get(composition_id).ok_or_else(
                        || DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        },
                    )?;
                    for transition in audio_track_transitions {
                        let audio_idx = audio_tracks
                            .iter()
                            .position(|t| t.id == transition.track_id)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("audio track `{}` not found", transition.track_id),
                            })?;
                        let audio_track = audio_tracks.get(audio_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("audio track `{}` not found", transition.track_id),
                            }
                        })?;
                        if audio_track.clips != transition.old_clips {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "audio track `{}` clips diverged in mirror during ripple",
                                    transition.track_id
                                ),
                            });
                        }
                        audio_track_indices.push(audio_idx);
                    }
                }

                let staged_timed_shapes = if timed_shape_transitions.is_empty() {
                    None
                } else {
                    Some(
                        apply_timed_shape_transitions(
                            project.timed_shapes(composition_id),
                            timed_shape_transitions,
                            false,
                        )
                        .map_err(|err| DaemonError::MirrorApply {
                            reason: format!(
                                "timed shapes diverged in mirror during ripple: {err}"
                            ),
                        })?,
                    )
                };

                {
                    let timeline = find_timeline_mut(project, composition_id)?;
                    for (track_idx, transition) in
                        track_indices.into_iter().zip(track_transitions.iter())
                    {
                        let track = timeline.tracks.get_mut(track_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", transition.track_id),
                            }
                        })?;
                        track.clips = transition.new_clips.clone();
                    }
                }

                if !audio_track_transitions.is_empty() {
                    let audio_tracks = project.audio_tracks.get_mut(composition_id).ok_or_else(
                        || DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        },
                    )?;
                    for (audio_idx, transition) in audio_track_indices
                        .into_iter()
                        .zip(audio_track_transitions.iter())
                    {
                        let audio_track = audio_tracks.get_mut(audio_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("audio track `{}` not found", transition.track_id),
                            }
                        })?;
                        audio_track.clips = transition.new_clips.clone();
                    }
                }

                if let Some(next_shapes) = staged_timed_shapes {
                    if next_shapes.is_empty() {
                        let _ = project.timed_shapes.remove(composition_id);
                    } else {
                        project
                            .timed_shapes
                            .insert(composition_id.clone(), next_shapes);
                    }
                }
            }
            DiffOp::TranscriptCutApplied {
                composition_id,
                transcript_id,
                removed_ranges,
                transcript_removed_ranges,
                old_timeline_duration,
                new_timeline_duration,
                track_deltas,
                audio_track_deltas,
                timed_shape_transitions,
                old_transcript_asset,
                new_transcript_asset,
                removed_words,
                reverted,
            } => {
                op.validate().map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
                let existing_asset = project.transcripts.get(transcript_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!("transcript `{transcript_id}` not found in mirror"),
                    }
                })?;
                if existing_asset != old_transcript_asset.as_ref() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("transcript `{transcript_id}` asset diverged in mirror"),
                    });
                }
                let existing_doc =
                    transcript_docs
                        .get(transcript_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!(
                                "transcript `{transcript_id}` document missing in mirror during cut"
                            ),
                        })?;
                let rebuilt_doc = apply_transcript_words_delta(
                    existing_doc,
                    transcript_removed_ranges,
                    removed_words,
                    *reverted,
                )
                .map_err(|err| DaemonError::MirrorApply {
                    reason: format!("transcript `{transcript_id}` delta failed in mirror: {err}"),
                })?;
                let rendered_rebuilt = rebuilt_doc.to_json_pretty().map_err(|err| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "rebuilt transcript `{transcript_id}` failed serialization in mirror: {err}"
                        ),
                    }
                })?;
                if rebuilt_doc.words.len() != new_transcript_asset.word_count as usize
                    || rebuilt_doc.duration() != new_transcript_asset.duration
                    || sha256_bytes(rendered_rebuilt.as_bytes()) != new_transcript_asset.sha256
                {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "rebuilt transcript `{transcript_id}` checksum diverged in mirror"
                        ),
                    });
                }

                let mut staged_tracks = Vec::with_capacity(track_deltas.len());
                {
                    let timeline = find_timeline_mut(project, composition_id)?;
                    if timeline.duration != *old_timeline_duration {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` timeline duration diverged in mirror"
                            ),
                        });
                    }
                    for delta in track_deltas {
                        let track_idx = timeline
                            .tracks
                            .iter()
                            .position(|t| t.id == delta.track_id)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", delta.track_id),
                            })?;
                        let track = timeline.tracks.get(track_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", delta.track_id),
                            }
                        })?;
                        let next_clips = apply_track_clips_delta(
                            &track.clips,
                            track.kind,
                            transcript_id,
                            removed_ranges,
                            transcript_removed_ranges,
                            delta,
                            *reverted,
                        )
                        .map_err(|err| DaemonError::MirrorApply {
                            reason: format!(
                                "track `{}` clips diverged in mirror during transcript cut: {err}",
                                delta.track_id
                            ),
                        })?;
                        staged_tracks.push((track_idx, next_clips));
                    }
                }

                let mut staged_audio_tracks = Vec::with_capacity(audio_track_deltas.len());
                if !audio_track_deltas.is_empty() {
                    let audio_tracks = project.audio_tracks.get(composition_id).ok_or_else(
                        || DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        },
                    )?;
                    for delta in audio_track_deltas {
                        let audio_idx = audio_tracks
                            .iter()
                            .position(|t| t.id == delta.track_id)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("audio track `{}` not found", delta.track_id),
                            })?;
                        let audio_track = audio_tracks.get(audio_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: format!("audio track `{}` not found", delta.track_id),
                            }
                        })?;
                        let next_clips = apply_audio_track_clips_delta(
                            &audio_track.clips,
                            removed_ranges,
                            delta,
                            *reverted,
                        )
                        .map_err(|err| DaemonError::MirrorApply {
                            reason: format!(
                                "audio track `{}` clips diverged in mirror during transcript cut: {err}",
                                delta.track_id
                            ),
                        })?;
                        staged_audio_tracks.push((audio_idx, next_clips));
                    }
                }

                let staged_timed_shapes = if timed_shape_transitions.is_empty() {
                    None
                } else {
                    Some(
                        apply_timed_shape_transitions(
                            project.timed_shapes(composition_id),
                            timed_shape_transitions,
                            *reverted,
                        )
                        .map_err(|err| DaemonError::MirrorApply {
                            reason: format!(
                                "timed shapes diverged in mirror during transcript cut: {err}"
                            ),
                        })?,
                    )
                };

                {
                    let timeline = find_timeline_mut(project, composition_id)?;
                    timeline.duration = *new_timeline_duration;
                    for (track_idx, next_clips) in staged_tracks {
                        let track = timeline.tracks.get_mut(track_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: "track disappeared during mirror transcript cut"
                                    .to_string(),
                            }
                        })?;
                        track.clips = next_clips;
                    }
                }

                if !staged_audio_tracks.is_empty() {
                    let audio_tracks = project.audio_tracks.get_mut(composition_id).ok_or_else(
                        || DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        },
                    )?;
                    for (audio_idx, next_clips) in staged_audio_tracks {
                        let audio_track = audio_tracks.get_mut(audio_idx).ok_or_else(|| {
                            DaemonError::MirrorApply {
                                reason: "audio track disappeared during mirror transcript cut"
                                    .to_string(),
                            }
                        })?;
                        audio_track.clips = next_clips;
                    }
                }

                if let Some(next_shapes) = staged_timed_shapes {
                    if next_shapes.is_empty() {
                        let _ = project.timed_shapes.remove(composition_id);
                    } else {
                        project
                            .timed_shapes
                            .insert(composition_id.clone(), next_shapes);
                    }
                }

                project
                    .transcripts
                    .insert(transcript_id.clone(), (**new_transcript_asset).clone());
                transcript_docs.insert(transcript_id.clone(), rebuilt_doc);
            }
            DiffOp::SmartMediaAdded { media } => {
                op.validate().map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
                if project.media.contains_key(&media.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("smart media `{}` already exists in mirror", media.id),
                    });
                }
                project.media.insert(media.id.clone(), media.clone());
            }
            DiffOp::SmartMediaRemoved { media_id } => {
                op.validate().map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
                if project.media.remove(media_id).is_none() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("smart media `{media_id}` not found in mirror"),
                    });
                }
            }
            DiffOp::SmartMediaUpdated {
                old_media,
                new_media,
            } => {
                op.validate().map_err(|err| DaemonError::MirrorApply {
                    reason: err.to_string(),
                })?;
                let existing = project.media.get_mut(&old_media.id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!("smart media `{}` not found in mirror", old_media.id),
                    }
                })?;
                if existing != old_media {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("smart media `{}` state diverged in mirror", old_media.id),
                    });
                }
                *existing = new_media.clone();
            }
            DiffOp::LayerUpdated {
                composition_id,
                page_id,
                layer_id,
                old_layer,
                new_layer,
            } => {
                validate_mirror_op(op)?;
                new_layer
                    .validate(&project.media)
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                let page = find_page_mut(project, composition_id, page_id)?;
                let layer = page
                    .layers
                    .iter_mut()
                    .find(|layer| layer.id == *layer_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("layer `{layer_id}` not found"),
                    })?;
                if layer != old_layer {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("layer `{layer_id}` state diverged in mirror"),
                    });
                }
                *layer = new_layer.clone();
            }
            DiffOp::PageBackgroundUpdated {
                composition_id,
                page_id,
                old_background,
                new_background,
            } => {
                validate_mirror_op(op)?;
                let page = find_page_mut(project, composition_id, page_id)?;
                if page.background != *old_background {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("page `{page_id}` background diverged in mirror"),
                    });
                }
                page.background = *new_background;
            }
            DiffOp::ClipAdded {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                validate_mirror_op(op)?;
                let timeline = timed_timeline(project, composition_id)?;
                let timeline_duration = timeline.duration;
                let track_kind = timeline
                    .tracks
                    .iter()
                    .find(|track| track.id == *track_id)
                    .map(|track| track.kind)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                if composition_has_clip_id(project, composition_id, &clip.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{}` already exists in mirror", clip.id),
                    });
                }
                let clip_range = clip
                    .validate_with_transcripts(
                        &project.media,
                        &project.transcripts,
                        timeline_duration,
                        track_kind,
                    )
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                {
                    let track = timeline
                        .tracks
                        .iter()
                        .find(|track| track.id == *track_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("track `{track_id}` not found"),
                        })?;
                    for existing in &track.clips {
                        let existing_range =
                            existing
                                .timeline_range()
                                .map_err(|err| DaemonError::MirrorApply {
                                    reason: err.to_string(),
                                })?;
                        if existing_range.intersects(clip_range) {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "clip `{}` overlaps existing clip `{}` in mirror",
                                    clip.id, existing.id
                                ),
                            });
                        }
                    }
                }
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                if *index > track.clips.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip insert index {index} out of bounds"),
                    });
                }
                track.clips.insert(*index, clip.clone());
            }
            DiffOp::ClipUpdated {
                composition_id,
                track_id,
                clip_id,
                old_clip,
                new_clip,
            } => {
                validate_mirror_op(op)?;
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|clip| clip.id == *clip_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` not found"),
                    })?;
                if clip != old_clip {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` state diverged in mirror"),
                    });
                }
                *clip = new_clip.clone();
            }
            DiffOp::ClipRemoved {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                validate_mirror_op(op)?;
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                let Some(existing) = track.clips.get(*index) else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip remove index {index} out of bounds"),
                    });
                };
                if existing != clip {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip at index {index} diverged in mirror"),
                    });
                }
                let _ = track.clips.remove(*index);
            }
            DiffOp::TrackReordered {
                composition_id,
                track_id,
                from_index,
                to_index,
            } => {
                validate_mirror_op(op)?;
                let timeline = find_timeline_mut(project, composition_id)?;
                let len = timeline.tracks.len();
                if *from_index >= len || *to_index >= len {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track reorder {from_index} -> {to_index} out of bounds"),
                    });
                }
                let matches = timeline
                    .tracks
                    .get(*from_index)
                    .is_some_and(|track| track.id == *track_id);
                if !matches {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track id mismatch at reorder index {from_index}"),
                    });
                }
                let moved = timeline.tracks.remove(*from_index);
                timeline.tracks.insert(*to_index, moved);
            }
            DiffOp::TrackVisibilityChanged {
                composition_id,
                track_id,
                old_visible,
                new_visible,
            } => {
                validate_mirror_op(op)?;
                let timeline = find_timeline_mut(project, composition_id)?;
                let track = timeline
                    .tracks
                    .iter_mut()
                    .find(|track| track.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` not found"),
                    })?;
                if track.visible != *old_visible {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track `{track_id}` visibility diverged in mirror"),
                    });
                }
                track.visible = *new_visible;
            }
            DiffOp::TimelineUpdated {
                composition_id,
                old_timeline,
                new_timeline,
            } => {
                validate_mirror_op(op)?;
                let timeline = find_timeline_mut(project, composition_id)?;
                if timeline != old_timeline {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("timeline of `{composition_id}` diverged in mirror"),
                    });
                }
                *timeline = new_timeline.clone();
            }
            DiffOp::AudioTrackAdded {
                composition_id,
                index,
                track,
            } => {
                validate_mirror_op(op)?;
                let duration = timed_timeline(project, composition_id)?.duration;
                validate_audio_track_mirror(project, track, duration)?;
                if composition_has_track_id(project, composition_id, &track.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("track `{}` already exists in mirror", track.id),
                    });
                }
                for clip in &track.clips {
                    if composition_has_clip_id(project, composition_id, &clip.id) {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("clip `{}` already exists in mirror", clip.id),
                        });
                    }
                }
                let existing_len = project.audio_tracks(composition_id).len();
                if *index > existing_len {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("audio track insert index {index} out of bounds"),
                    });
                }
                project
                    .audio_tracks
                    .entry(composition_id.clone())
                    .or_default()
                    .insert(*index, track.clone());
            }
            DiffOp::AudioTrackUpdated {
                composition_id,
                track_id,
                old_track,
                new_track,
            } => {
                validate_mirror_op(op)?;
                let duration = timed_timeline(project, composition_id)?.duration;
                validate_audio_track_mirror(project, new_track, duration)?;
                let tracks = project
                    .audio_tracks
                    .get_mut(composition_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!(
                            "audio track `{track_id}` not found in composition `{composition_id}`"
                        ),
                    })?;
                let track = tracks
                    .iter_mut()
                    .find(|track| track.id == *track_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("audio track `{track_id}` not found"),
                    })?;
                if track != old_track {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("audio track `{track_id}` state diverged in mirror"),
                    });
                }
                *track = new_track.clone();
            }
            DiffOp::AudioTrackRemoved {
                composition_id,
                index,
                track,
            } => {
                validate_mirror_op(op)?;
                let became_empty = {
                    let tracks = project
                        .audio_tracks
                        .get_mut(composition_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found"
                            ),
                        })?;
                    let Some(existing) = tracks.get(*index) else {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("audio track remove index {index} out of bounds"),
                        });
                    };
                    if existing != track {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("audio track at index {index} diverged in mirror"),
                        });
                    }
                    let _ = tracks.remove(*index);
                    tracks.is_empty()
                };
                if became_empty {
                    let _ = project.audio_tracks.remove(composition_id);
                }
            }
            DiffOp::AudioClipAdded {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                validate_mirror_op(op)?;
                let duration = timed_timeline(project, composition_id)?.duration;
                if composition_has_clip_id(project, composition_id, &clip.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{}` already exists in mirror", clip.id),
                    });
                }
                validate_audio_clip_mirror(project, clip, duration)?;
                let track_index = find_audio_track_index_mirror(project, composition_id, track_id)?;
                let clip_range = clip
                    .timeline_range()
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                {
                    let track = project
                        .audio_tracks(composition_id)
                        .get(track_index)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("audio track `{track_id}` not found"),
                        })?;
                    if *index > track.clips.len() {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("audio clip insert index {index} out of bounds"),
                        });
                    }
                    for existing in &track.clips {
                        let existing_range =
                            existing
                                .timeline_range()
                                .map_err(|err| DaemonError::MirrorApply {
                                    reason: err.to_string(),
                                })?;
                        if existing_range.intersects(clip_range) {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "audio clip `{}` overlaps existing clip `{}` in mirror",
                                    clip.id, existing.id
                                ),
                            });
                        }
                    }
                }
                let track = project
                    .audio_tracks
                    .get_mut(composition_id)
                    .and_then(|tracks| tracks.get_mut(track_index))
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("audio track `{track_id}` not found"),
                    })?;
                track.clips.insert(*index, clip.clone());
            }
            DiffOp::AudioClipUpdated {
                composition_id,
                track_id,
                clip_id,
                old_clip,
                new_clip,
            } => {
                validate_mirror_op(op)?;
                let duration = timed_timeline(project, composition_id)?.duration;
                validate_audio_clip_mirror(project, new_clip, duration)?;
                let track_index = find_audio_track_index_mirror(project, composition_id, track_id)?;
                let new_range =
                    new_clip
                        .timeline_range()
                        .map_err(|err| DaemonError::MirrorApply {
                            reason: err.to_string(),
                        })?;
                {
                    let track = project
                        .audio_tracks(composition_id)
                        .get(track_index)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("audio track `{track_id}` not found"),
                        })?;
                    for existing in &track.clips {
                        if existing.id == *clip_id {
                            continue;
                        }
                        let existing_range =
                            existing
                                .timeline_range()
                                .map_err(|err| DaemonError::MirrorApply {
                                    reason: err.to_string(),
                                })?;
                        if existing_range.intersects(new_range) {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "audio clip `{clip_id}` overlaps existing clip `{}` in mirror",
                                    existing.id
                                ),
                            });
                        }
                    }
                }
                let track = project
                    .audio_tracks
                    .get_mut(composition_id)
                    .and_then(|tracks| tracks.get_mut(track_index))
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("audio track `{track_id}` not found"),
                    })?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|clip| clip.id == *clip_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("audio clip `{clip_id}` not found"),
                    })?;
                if clip != old_clip {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("audio clip `{clip_id}` state diverged in mirror"),
                    });
                }
                *clip = new_clip.clone();
            }
            DiffOp::AudioClipRemoved {
                composition_id,
                track_id,
                index,
                clip,
            } => {
                validate_mirror_op(op)?;
                let track_index = find_audio_track_index_mirror(project, composition_id, track_id)?;
                let track = project
                    .audio_tracks
                    .get_mut(composition_id)
                    .and_then(|tracks| tracks.get_mut(track_index))
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("audio track `{track_id}` not found"),
                    })?;
                let Some(existing) = track.clips.get(*index) else {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("audio clip remove index {index} out of bounds"),
                    });
                };
                if existing != clip {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("audio clip at index {index} diverged in mirror"),
                    });
                }
                let _ = track.clips.remove(*index);
            }
            DiffOp::ProjectTitleUpdated {
                old_title,
                new_title,
            } => {
                validate_mirror_op(op)?;
                if project.title != *old_title {
                    return Err(DaemonError::MirrorApply {
                        reason: "project title diverged in mirror".to_string(),
                    });
                }
                project.title = new_title.clone();
            }
            DiffOp::DeliverableUpdated {
                deliverable_id,
                old_deliverable,
                new_deliverable,
            } => {
                validate_mirror_op(op)?;
                new_deliverable
                    .validate(&project.compositions)
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                let deliverable =
                    project
                        .deliverables
                        .get_mut(deliverable_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("deliverable `{deliverable_id}` not found"),
                        })?;
                if deliverable != old_deliverable {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("deliverable `{deliverable_id}` state diverged in mirror"),
                    });
                }
                *deliverable = new_deliverable.clone();
            }
            DiffOp::TimedShapeAdded {
                composition_id,
                index,
                shape_layer,
            } => {
                validate_mirror_op(op)?;
                let timeline_duration = timed_timeline(project, composition_id)?.duration;
                let _ = shape_layer
                    .validate(timeline_duration, &project.variables)
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                let existing = project.timed_shapes(composition_id);
                if existing.len() >= MAX_TIMED_SHAPES_PER_COMPOSITION {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{composition_id}` exceeds maximum timed shapes ({MAX_TIMED_SHAPES_PER_COMPOSITION})"
                        ),
                    });
                }
                if existing.iter().any(|s| s.id == shape_layer.id) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "timed shape `{}` already exists in composition `{composition_id}`",
                            shape_layer.id
                        ),
                    });
                }
                if *index > existing.len() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("timed shape insert index {index} out of bounds"),
                    });
                }
                project
                    .timed_shapes
                    .entry(composition_id.clone())
                    .or_default()
                    .insert(*index, shape_layer.clone());
            }
            DiffOp::TimedShapeUpdated {
                composition_id,
                shape_id,
                old_shape,
                new_shape,
            } => {
                validate_mirror_op(op)?;
                let timeline_duration = timed_timeline(project, composition_id)?.duration;
                let _ = new_shape
                    .validate(timeline_duration, &project.variables)
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: err.to_string(),
                    })?;
                let shapes = project.timed_shapes.get_mut(composition_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "timed shape `{shape_id}` not found in composition `{composition_id}`"
                        ),
                    }
                })?;
                let target = shapes
                    .iter_mut()
                    .find(|s| s.id == *shape_id)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!(
                            "timed shape `{shape_id}` not found in composition `{composition_id}`"
                        ),
                    })?;
                if target != old_shape {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("timed shape `{shape_id}` state diverged in mirror"),
                    });
                }
                *target = new_shape.clone();
            }
            DiffOp::TimedShapeRemoved {
                composition_id,
                index,
                shape_layer,
            } => {
                validate_mirror_op(op)?;
                let became_empty = {
                    let shapes = project.timed_shapes.get_mut(composition_id).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!(
                                "timed shapes for composition `{composition_id}` not found"
                            ),
                        }
                    })?;
                    let Some(existing) = shapes.get(*index) else {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("timed shape remove index {index} out of bounds"),
                        });
                    };
                    if existing != shape_layer {
                        return Err(DaemonError::MirrorApply {
                            reason: format!("timed shape at index {index} diverged in mirror"),
                        });
                    }
                    let _ = shapes.remove(*index);
                    shapes.is_empty()
                };
                if became_empty {
                    let _ = project.timed_shapes.remove(composition_id);
                }
            }
        }
    }
    Ok(())
}

/// Commands dispatched from the UI shell to the background `zondad` bridge thread.
#[derive(Debug)]
pub enum BridgeCommand {
    NewDefaultProject {
        name: String,
    },
    OpenFolder {
        path: PathBuf,
    },
    SwitchProject {
        path: PathBuf,
    },
    RefreshProjects,
    FetchCommands,
    ReloadPlugins,
    FetchSkills {
        request_gen: u64,
    },
    ToggleSkill {
        skill_id: String,
        enabled: bool,
        scope: SkillToggleScope,
        request_gen: u64,
    },
    ApplyBrandKit {
        brand_kit_id: String,
    },
    ApplyPlatformPreset {
        composition_id: String,
        preset_id: String,
    },
    InstantiateCopyTemplate {
        deliverable_id: String,
        template_id: String,
        copy_doc_id: Option<String>,
        language: Option<String>,
    },
    Undo,
    Redo,
    DispatchTx {
        transaction: Transaction,
    },
    DispatchTranscriptCut {
        project_dir: PathBuf,
        transaction: Transaction,
    },
    DispatchTranscriptCutTracked {
        project_dir: PathBuf,
        transaction: Transaction,
        request_id: u64,
    },
    FetchSnapshots,
    CreateSnapshot {
        label: String,
    },
    RestoreSnapshot {
        snapshot_id: String,
    },
    RenderSnapshotFrame {
        snapshot_id: String,
        deliverable_id: String,
        target: SnapshotRenderTarget,
    },
    UndoChatTurn {
        thread_id: String,
        turn_id: String,
        pre_revision: u64,
    },
    StartExportJob {
        deliverable_id: String,
        format: ExportFormat,
        output_name: Option<String>,
    },
    CancelExportJob {
        job_id: String,
    },
    ListExportJobs,
    LoadChatState {
        locale: String,
        preferred_thread_id: Option<String>,
    },
    SelectChatThread {
        thread_id: String,
    },
    /// Reads the thread on screen again; answered by [`BridgeEvent::ChatThreadRefreshed`].
    RefreshChatThread {
        thread_id: String,
    },
    StartChatThread {
        profile: ChatAgentProfile,
        thread_id: Option<String>,
        title: Option<String>,
    },
    SendChatPrompt {
        existing_thread_id: Option<String>,
        create_thread_id: Option<String>,
        profile: ChatAgentProfile,
        prompt: String,
        attachments: Vec<ChatAttachmentInput>,
        workspace_context: Option<Box<WorkspaceContextPayload>>,
    },
    /// Updates a chat thread's live session config option and/or fallback permission policy.
    SetChatConfig {
        thread_id: String,
        profile: ChatAgentProfile,
        config_id: Option<String>,
        value: Option<String>,
        fallback_permission_policy: Option<ChatFallbackPermissionPolicy>,
    },
    CancelChatTurn {
        thread_id: String,
    },
    /// Answers an agent's permission question with one of the options it offered, or with
    /// none to leave it unanswered.
    AnswerChatPermission {
        thread_id: String,
        request_id: String,
        option_id: Option<String>,
    },
    /// Checks whether `profile` can be reached. Runs beside the command queue, since the
    /// daemon launches the agent before answering.
    CheckChatAgent {
        profile: ChatAgentProfile,
    },
    /// Installs `profile` into Zonda's own folder, then reports whether it can be reached.
    /// Runs beside the command queue like [`Self::CheckChatAgent`]: the download takes minutes.
    InstallChatAgent {
        profile: ChatAgentProfile,
    },
    RefreshActiveSkills {
        locale: String,
    },
    ImportMedia {
        source_path: PathBuf,
    },
    RelinkMissingMedia {
        search_dir: PathBuf,
        require_checksum_match: bool,
    },
    ConsolidateMedia {
        media_ids: Vec<String>,
    },
    FetchExternalMcpServers,
    UpsertExternalMcpServer {
        server: ExternalMcpServerEntry,
        preserve_existing_secrets: bool,
    },
    ToggleExternalMcpServer {
        name: String,
        enabled: bool,
    },
    DeleteExternalMcpServer {
        name: String,
    },
    ListSecrets,
    SetSecret {
        key: String,
        value: SecretInput,
    },
    DeleteSecret {
        key: String,
    },
    ListMediaJobs,
    CancelMediaJob {
        job_id: String,
    },
    AudioSynth {
        request: AudioSynthRequest,
    },
    AudioSynthTracked {
        project_dir: PathBuf,
        request_id: u64,
        request: AudioSynthRequest,
    },
    StartMatteSegmentJob {
        request: zonda_proto::MatteSegmentRequest,
    },
    ListMediaTools,
    StartImageGen {
        request: zonda_proto::ImageGenRequest,
    },
    StartVideoGen {
        request: VideoGenRequest,
    },
    StartInpaintEdit {
        request: zonda_proto::InpaintEditRequest,
    },
}

/// State updates pushed from the background `zondad` bridge thread back to the UI shell.
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    Connected {
        pid: u32,
        port: u16,
        recent_projects: Vec<RegistryEntry>,
        active_mirror: Option<ReadOnlyMirror>,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        plugins_catalog: Option<BrandPresetsCatalog>,
        social_copy_catalog: Option<SocialCopyCatalog>,
        skills_catalog: Option<SkillsCatalog>,
        snapshots: Option<Vec<TimeTravelSnapshot>>,
    },
    Disconnected {
        reason: String,
    },
    ProjectsUpdated {
        recent_projects: Vec<RegistryEntry>,
        active_mirror: Option<ReadOnlyMirror>,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        plugins_catalog: Option<BrandPresetsCatalog>,
        social_copy_catalog: Option<SocialCopyCatalog>,
        skills_catalog: Option<SkillsCatalog>,
        snapshots: Option<Vec<TimeTravelSnapshot>>,
    },
    CommandsLoaded {
        registry: CommandRegistryResponse,
    },
    PluginsLoaded {
        project_dir: Option<PathBuf>,
        catalog: BrandPresetsCatalog,
        social_copy_catalog: Option<SocialCopyCatalog>,
        skills_catalog: Option<SkillsCatalog>,
        command_registry: Option<CommandRegistryResponse>,
    },
    SkillsLoaded {
        project_dir: Option<PathBuf>,
        catalog: SkillsCatalog,
        request_gen: u64,
    },
    SkillToggled {
        project_dir: Option<PathBuf>,
        skill_id: String,
        catalog: SkillsCatalog,
        request_gen: u64,
    },
    /// The answer to a request sent with [`DaemonBridge::send_tracked`].
    Reply {
        request_id: u64,
        event: Box<BridgeEvent>,
    },
    MirrorSynced {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        snapshots: Option<Vec<TimeTravelSnapshot>>,
        force_copy_sync: bool,
        transcript_cut_request_id: Option<u64>,
    },
    TranscriptCutFailed {
        project_dir: PathBuf,
        request_id: u64,
        reason: String,
    },
    SnapshotsLoaded {
        project_dir: PathBuf,
        snapshots: Vec<TimeTravelSnapshot>,
    },
    SnapshotCreated {
        project_dir: PathBuf,
        snapshot: TimeTravelSnapshot,
    },
    SnapshotRestored {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        snapshot_id: String,
    },
    ExportJobsLoaded {
        jobs: Vec<ExportJobRecord>,
    },
    ExportJobUpdated {
        job: ExportJobRecord,
    },
    SecretsLoaded {
        secrets: Vec<SecretMetadata>,
    },
    SecretSaved {
        key: String,
        secrets: Vec<SecretMetadata>,
    },
    SecretDeleted {
        key: String,
        deleted: bool,
        secrets: Vec<SecretMetadata>,
    },
    MediaJobsLoaded {
        jobs: Vec<MediaJobRecord>,
    },
    MediaJobUpdated {
        job: MediaJobRecord,
    },
    AudioSynthCompleted {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        result: AudioSynthResult,
        request_id: Option<u64>,
    },
    AudioSynthFailed {
        project_dir: PathBuf,
        request_id: u64,
        reason: String,
    },
    MediaToolsLoaded {
        tools: Vec<MediaToolSummary>,
    },
    ImageGenStarted {
        job: MediaJobRecord,
    },
    VideoGenStarted {
        job: MediaJobRecord,
    },
    ChatStateLoaded {
        project_dir: PathBuf,
        /// `None` when the list could not be read; what is on screen stays.
        listing: Option<ChatListing>,
        active_thread: Option<ChatThreadSnapshot>,
        active_skills: Vec<ActiveSkillBadge>,
        /// Why the list or the thread is missing.
        error: Option<String>,
    },
    ChatThreadSelected {
        project_dir: PathBuf,
        snapshot: ChatThreadSnapshot,
        listing: Option<ChatListing>,
    },
    ChatThreadRefreshed {
        project_dir: PathBuf,
        thread_id: String,
        result: Result<ChatThreadSnapshot, String>,
    },
    /// Stream events may not have reached this client: its WebSocket was replaced, or fell too
    /// far behind.
    ChatEventsMissed,
    ChatPromptSubmitted {
        project_dir: PathBuf,
        snapshot: ChatThreadSnapshot,
        listing: Option<ChatListing>,
        ack: ChatPromptAck,
        prompt: String,
    },
    ChatCancelAck {
        project_dir: PathBuf,
        thread_id: String,
        cancelled: bool,
    },
    ChatAgentEvent {
        project_dir: PathBuf,
        thread_id: String,
        turn_id: String,
        sequence: u64,
        event: ChatAgentEvent,
    },
    ChatTurnReceiptUpdated {
        project_dir: PathBuf,
        thread_id: String,
        turn_id: String,
        snapshot_link: TurnSnapshotLink,
        diff_summary: Box<TurnDiffSummary>,
    },
    SnapshotFrameRendered {
        project_dir: PathBuf,
        snapshot_id: String,
        deliverable_id: String,
        target: SnapshotRenderTarget,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    SnapshotFrameRenderFailed {
        project_dir: PathBuf,
        snapshot_id: String,
        deliverable_id: String,
        target: SnapshotRenderTarget,
        reason: String,
    },
    ChatTurnUndone {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        thread_id: String,
        turn_id: String,
        restored_revision: u64,
    },
    /// An agent is waiting for the person to allow or deny a tool call.
    ChatPermissionRequested {
        project_dir: PathBuf,
        thread_id: String,
        turn_id: String,
        request: ChatPermissionRequest,
    },
    /// The daemon took an answer to a permission question; `answered` is false when the
    /// question was no longer open.
    ChatPermissionAnswered {
        project_dir: PathBuf,
        thread_id: String,
        request_id: String,
        answered: bool,
    },
    ChatAgentStatusChecked {
        profile: ChatAgentProfile,
        status: ChatAgentStatus,
        session_config: Option<ChatSessionConfigState>,
        prompt_capabilities: Option<ChatPromptCapabilities>,
    },
    /// The daemon accepted a chat session configuration or fallback policy update.
    ChatSessionConfigUpdated {
        project_dir: PathBuf,
        thread_id: String,
        profile: Option<ChatAgentProfile>,
        session_config: ChatSessionConfigState,
        preferences: ChatThreadPreferences,
        prompt_capabilities: ChatPromptCapabilities,
    },
    ActiveSkillsLoaded {
        active_skills: Vec<ActiveSkillBadge>,
    },
    MediaImported {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        media: SmartMedia,
    },
    MediaRelinked {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        relinked_count: usize,
        remaining_missing_count: usize,
    },
    MediaConsolidated {
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        consolidated_count: usize,
        already_local_count: usize,
    },
    ExternalMcpServersLoaded {
        servers: Vec<ExternalMcpServerEntry>,
    },
    ExternalMcpServerUpserted {
        server: ExternalMcpServerEntry,
        servers: Vec<ExternalMcpServerEntry>,
    },
    ExternalMcpServerToggled {
        server: ExternalMcpServerEntry,
        servers: Vec<ExternalMcpServerEntry>,
    },
    ExternalMcpServerDeleted {
        deleted: String,
        servers: Vec<ExternalMcpServerEntry>,
    },
    ActionError {
        kind: BridgeActionErrorKind,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeActionErrorKind {
    CreateProject,
    OpenProject,
    Undo,
    Redo,
    FetchCommands,
    FetchPlugins,
    FetchSkills,
    ToggleSkill,
    ApplyBrandKit,
    ApplyPlatformPreset,
    InstantiateCopyTemplate,
    Transaction,
    TranscriptCut,
    FetchSnapshots,
    CreateSnapshot,
    RestoreSnapshot,
    UndoChatTurn,
    ExportJob,
    Chat,
    ChatConfig,
    ImportMedia,
    RelinkMedia,
    ConsolidateMedia,
    ExternalMcp,
    Secrets,
    MediaJob,
    ListMediaTools,
}

struct BridgeRequest {
    cmd: BridgeCommand,
    reply: ReplyTo,
    request_id: Option<u64>,
}

/// Where the answer to a request goes. Goes with the request to whatever answers it.
struct ReplyTo {
    /// The caller blocked on the answer. Without one the answer is an event in the inbox.
    caller: Option<mpsc::SyncSender<BridgeEvent>>,
    unanswered: UnansweredRequest,
}

impl ReplyTo {
    /// Delivers the answer, to the inbox when the caller has stopped waiting. Only then does the
    /// request stop being unanswered.
    fn deliver(self, inbox: &Arc<Mutex<Vec<BridgeEvent>>>, waker: &SharedWaker, ev: BridgeEvent) {
        let undelivered = match self.caller {
            Some(caller) => match caller.try_send(ev) {
                Ok(()) => None,
                Err(
                    mpsc::TrySendError::Full(unsent) | mpsc::TrySendError::Disconnected(unsent),
                ) => Some(unsent),
            },
            None => Some(ev),
        };
        if let Some(ev) = undelivered {
            push_event(inbox, waker, ev);
        }
        drop(self.unanswered);
    }
}

type UnansweredNames = Arc<Mutex<Vec<String>>>;

/// Lists a request as unanswered for as long as it lives, however the request ends.
struct UnansweredRequest {
    name: String,
    names: UnansweredNames,
}

impl UnansweredRequest {
    fn new(name: String, names: &UnansweredNames) -> Self {
        names
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name.clone());
        Self {
            name,
            names: Arc::clone(names),
        }
    }
}

impl Drop for UnansweredRequest {
    fn drop(&mut self) {
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = names.iter().position(|name| *name == self.name) {
            names.remove(at);
        }
    }
}

/// The kind of a command without its contents, which can hold secrets.
fn command_name(cmd: &BridgeCommand) -> String {
    /// Keeps the first piece a derived `Debug` writes, the variant's name, and stops it there.
    struct FirstPiece(String);
    impl fmt::Write for FirstPiece {
        fn write_str(&mut self, piece: &str) -> fmt::Result {
            self.0.push_str(piece);
            Err(fmt::Error)
        }
    }
    let mut name = FirstPiece(String::new());
    let _ = fmt::write(&mut name, format_args!("{cmd:?}"));
    name.0
}

#[cfg(test)]
pub(crate) struct TestBridgeRecorder {
    rx: tokio_mpsc::UnboundedReceiver<BridgeRequest>,
}

#[cfg(test)]
impl TestBridgeRecorder {
    pub(crate) fn drain_commands(&mut self) -> Vec<BridgeCommand> {
        let mut out = Vec::new();
        while let Ok(req) = self.rx.try_recv() {
            out.push(req.cmd);
        }
        out
    }
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;
type SharedWaker = Arc<Mutex<Option<WakeCallback>>>;

/// Rune-free asynchronous bridge managing `zondad` auto-spawn, HTTP commands, and live WebSocket
/// mirror synchronization on a background Tokio runtime thread.
pub struct DaemonBridge {
    tx: tokio_mpsc::UnboundedSender<BridgeRequest>,
    inbox: Arc<Mutex<Vec<BridgeEvent>>>,
    waker: SharedWaker,
    unanswered: UnansweredNames,
}

impl DaemonBridge {
    /// Creates an inert disconnected bridge without spawning any background thread or daemon.
    pub fn disconnected() -> Self {
        let (tx, _rx) = tokio_mpsc::unbounded_channel::<BridgeRequest>();
        Self {
            tx,
            inbox: Arc::new(Mutex::new(Vec::new())),
            waker: Arc::new(Mutex::new(None)),
            unanswered: UnansweredNames::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn mock_for_test() -> (Self, TestBridgeRecorder) {
        let (tx, rx) = tokio_mpsc::unbounded_channel::<BridgeRequest>();
        (
            Self {
                tx,
                inbox: Arc::new(Mutex::new(Vec::new())),
                waker: Arc::new(Mutex::new(None)),
                unanswered: UnansweredNames::default(),
            },
            TestBridgeRecorder { rx },
        )
    }

    /// Starts the background `zondad` bridge thread.
    ///
    /// Performs an initial bounded bootstrap wait (`bootstrap_timeout`) when non-zero so headless
    /// snapshots display the connected emerald status chip deterministically without duplicating
    /// events into the live inbox.
    pub fn start(
        paths: DaemonPaths,
        initial_project: Option<PathBuf>,
        bootstrap_timeout: Duration,
    ) -> (Self, Option<BridgeEvent>) {
        let (tx, mut rx) = tokio_mpsc::unbounded_channel::<BridgeRequest>();
        let inbox: Arc<Mutex<Vec<BridgeEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let waker: SharedWaker = Arc::new(Mutex::new(None));
        let (mut boot_tx, boot_rx) = if bootstrap_timeout.is_zero() {
            (None, None)
        } else {
            let (btx, brx) = mpsc::sync_channel::<BridgeEvent>(1);
            (Some(btx), Some(brx))
        };

        let inbox_bg = Arc::clone(&inbox);
        let waker_bg = Arc::clone(&waker);
        let unanswered = UnansweredNames::default();
        let connecting = UnansweredRequest::new("Connect".to_string(), &unanswered);

        let _ = std::thread::Builder::new()
            .name("zonda-ui-daemon-bridge".to_string())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    deliver_boot_event(
                        &mut boot_tx,
                        &inbox_bg,
                        &waker_bg,
                        BridgeEvent::Disconnected {
                            reason: "failed to start tokio runtime".to_string(),
                        },
                    );
                    return;
                };

                rt.block_on(async move {
                    let mut conn = match DaemonConnection::connect_or_spawn(&paths).await {
                        Ok(c) => Some(c),
                        Err(err) => {
                            deliver_boot_event(
                                &mut boot_tx,
                                &inbox_bg,
                                &waker_bg,
                                BridgeEvent::Disconnected {
                                    reason: err.to_string(),
                                },
                            );
                            None
                        }
                    };

                    let mut active_mirror: Option<ReadOnlyMirror> = None;
                    let mut ws_stream: Option<WsEventStream> = None;
                    let mut recent_local_tx_echoes: VecDeque<LocalTxEcho> =
                        VecDeque::with_capacity(MAX_LOCAL_TX_ECHOES);
                    let mut snapshot_render_limiter = SnapshotRenderLimiter::new();

                    if let Some(c) = conn.as_ref() {
                        let mut recent_projects = c
                            .list_projects(Some(&paths.config_dir))
                            .await
                            .map(|r| r.projects)
                            .unwrap_or_default();

                        let target_project = initial_project.or_else(|| {
                            recent_projects.first().map(|entry| PathBuf::from(&entry.path))
                        });

                        if let Some(proj_path) = target_project
                            && let Ok(info) = c.open_project(&proj_path, Some(&paths.config_dir)).await
                        {
                            let mirror = baseline_or_fallback(c, info).await;
                            let canonical_dir = mirror.project_dir().to_path_buf();
                            active_mirror = Some(mirror);
                            if let Ok(reg) = c.list_projects(Some(&paths.config_dir)).await {
                                recent_projects = reg.projects;
                            }
                            if let Ok(ws) = c.connect_ws(Some(canonical_dir.as_path())).await {
                                ws_stream = Some(ws);
                            }
                        } else if let Ok(ws) = c.connect_ws(None).await {
                            ws_stream = Some(ws);
                        }

                        let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
                        let command_registry = c
                            .list_commands(active_dir, Some(&paths.config_dir))
                            .await
                            .ok();
                        let (plugins_catalog, social_copy_catalog, skills_catalog) = match c
                            .list_plugins_bundle(
                                active_mirror.as_ref().map(|m| m.project_dir()),
                                Some(&paths.config_dir),
                            )
                            .await
                        {
                            Ok((bp, sc, sk)) => (Some(bp), Some(sc), Some(sk)),
                            Err(_) => (None, None, None),
                        };
                        let snapshots = fetch_snapshots_best_effort(c, active_dir).await;

                        let disc = c.discovery();
                        let boot_ev = BridgeEvent::Connected {
                            pid: disc.pid,
                            port: disc.port,
                            recent_projects,
                            active_mirror: active_mirror.clone(),
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            plugins_catalog,
                            social_copy_catalog,
                            skills_catalog,
                            snapshots,
                        };
                        deliver_boot_event(&mut boot_tx, &inbox_bg, &waker_bg, boot_ev);
                    }
                    drop(connecting);

                    let (audio_synth_done_tx, mut audio_synth_done_rx) =
                        tokio_mpsc::unbounded_channel::<AudioSynthTaskCompletion>();

                    loop {
                        tokio::select! {
                            maybe_done = audio_synth_done_rx.recv() => {
                                let Some(done) = maybe_done else {
                                    continue;
                                };
                                let has_reply = done.reply.caller.is_some();
                                let (maybe_response_ev, transport_lost) = finalize_audio_synth_task(
                                    &mut conn,
                                    &paths,
                                    done.project_dir,
                                    done.tracked_id,
                                    has_reply,
                                    done.outcome,
                                    &mut active_mirror,
                                    &mut ws_stream,
                                    &mut recent_local_tx_echoes,
                                )
                                .await;
                                if let Some(disconnected_reason) = transport_lost {
                                    push_event(
                                        &inbox_bg,
                                        &waker_bg,
                                        BridgeEvent::Disconnected {
                                            reason: disconnected_reason,
                                        },
                                    );
                                }
                                if let Some(response_ev) = maybe_response_ev {
                                    done.reply.deliver(&inbox_bg, &waker_bg, response_ev);
                                }
                            }
                            maybe_req = rx.recv() => {
                                let Some(mut req) = maybe_req else {
                                    break;
                                };
                                if conn.is_none()
                                    && let Ok(reconnected) = DaemonConnection::connect_or_spawn(&paths).await
                                {
                                    let recent_projects = reconnected
                                        .list_projects(Some(&paths.config_dir))
                                        .await
                                        .map(|r| r.projects)
                                        .unwrap_or_default();
                                    if let Some(existing_dir) =
                                        active_mirror.as_ref().map(|m| m.project_dir().to_path_buf())
                                        && let Ok(fresh) =
                                            ReadOnlyMirror::baseline(&reconnected, &existing_dir).await
                                    {
                                        active_mirror = Some(fresh);
                                    }
                                    let ws_target =
                                        active_mirror.as_ref().map(|m| m.project_dir());
                                    ws_stream = reconnected.connect_ws(ws_target).await.ok();
                                    let command_registry = reconnected
                                        .list_commands(ws_target, Some(&paths.config_dir))
                                        .await
                                        .ok();
                                    let (plugins_catalog, social_copy_catalog, skills_catalog) = match reconnected
                                        .list_plugins_bundle(ws_target, Some(&paths.config_dir))
                                        .await
                                    {
                                        Ok((bp, sc, sk)) => (Some(bp), Some(sc), Some(sk)),
                                        Err(_) => (None, None, None),
                                    };
                                    let snapshots =
                                        fetch_snapshots_best_effort(&reconnected, ws_target).await;
                                    let disc = reconnected.discovery();
                                    push_event(
                                        &inbox_bg,
                                        &waker_bg,
                                        BridgeEvent::Connected {
                                            pid: disc.pid,
                                            port: disc.port,
                                            recent_projects,
                                            active_mirror: active_mirror.clone(),
                                            ws_live: ws_stream.is_some(),
                                            command_registry,
                                            plugins_catalog,
                                            social_copy_catalog,
                                            skills_catalog,
                                            snapshots,
                                        },
                                    );
                                    conn = Some(reconnected);
                                }
                                let agent_task = match &req.cmd {
                                    BridgeCommand::CheckChatAgent { profile } => {
                                        Some((*profile, ChatAgentTask::Check))
                                    }
                                    BridgeCommand::InstallChatAgent { profile } => {
                                        Some((*profile, ChatAgentTask::Install))
                                    }
                                    _ => None,
                                };
                                if let Some((profile, task)) = agent_task {
                                    spawn_chat_agent_task(
                                        conn.clone(),
                                        active_mirror
                                            .as_ref()
                                            .map(|m| m.project_dir().to_path_buf()),
                                        profile,
                                        task,
                                        Arc::clone(&inbox_bg),
                                        Arc::clone(&waker_bg),
                                        req.reply,
                                    );
                                    continue;
                                }
                                match req.cmd {
                                    BridgeCommand::RenderSnapshotFrame {
                                        snapshot_id,
                                        deliverable_id,
                                        target,
                                    } => {
                                        spawn_render_snapshot_frame_task(
                                            &mut snapshot_render_limiter,
                                            conn.clone(),
                                            active_mirror
                                                .as_ref()
                                                .map(|m| m.project_dir().to_path_buf()),
                                            snapshot_id,
                                            deliverable_id,
                                            target,
                                            Arc::clone(&inbox_bg),
                                            Arc::clone(&waker_bg),
                                            req.reply,
                                        );
                                        continue;
                                    }
                                    BridgeCommand::AudioSynth { request } => {
                                        spawn_audio_synth_task(
                                            conn.clone(),
                                            active_mirror
                                                .as_ref()
                                                .map(|m| m.project_dir().to_path_buf()),
                                            None,
                                            paths.config_dir.clone(),
                                            request,
                                            audio_synth_done_tx.clone(),
                                            req.reply,
                                        );
                                        continue;
                                    }
                                    BridgeCommand::AudioSynthTracked {
                                        project_dir,
                                        request_id,
                                        request,
                                    } => {
                                        let matches_active = active_mirror
                                            .as_ref()
                                            .is_some_and(|m| m.project_dir() == project_dir.as_path());
                                        if !matches_active {
                                            let stale_ev = BridgeEvent::AudioSynthFailed {
                                                project_dir,
                                                request_id,
                                                reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                                            };
                                            req.reply.deliver(&inbox_bg, &waker_bg, stale_ev);
                                            continue;
                                        }
                                        spawn_audio_synth_task(
                                            conn.clone(),
                                            Some(project_dir),
                                            Some(request_id),
                                            paths.config_dir.clone(),
                                            request,
                                            audio_synth_done_tx.clone(),
                                            req.reply,
                                        );
                                        continue;
                                    }
                                    other_cmd => {
                                        req.cmd = other_cmd;
                                    }
                                }
                                let prev_project_dir = active_mirror
                                    .as_ref()
                                    .map(|m| m.project_dir().to_path_buf());
                                let (response_ev, transport_lost) = handle_bridge_command(
                                    &mut conn,
                                    &paths,
                                    req.cmd,
                                    &mut active_mirror,
                                    &mut ws_stream,
                                    &mut recent_local_tx_echoes,
                                )
                                .await;
                                let next_project_dir = active_mirror
                                    .as_ref()
                                    .map(|m| m.project_dir().to_path_buf());
                                if transport_lost.is_some() || prev_project_dir != next_project_dir {
                                    snapshot_render_limiter.abort_all();
                                }
                                if let Some(disconnected_reason) = transport_lost {
                                    push_event(
                                        &inbox_bg,
                                        &waker_bg,
                                        BridgeEvent::Disconnected {
                                            reason: disconnected_reason,
                                        },
                                    );
                                }
                                let response_ev = match req.request_id {
                                    Some(request_id) => BridgeEvent::Reply {
                                        request_id,
                                        event: Box::new(response_ev),
                                    },
                                    None => response_ev,
                                };
                                req.reply.deliver(&inbox_bg, &waker_bg, response_ev);
                            }
                            maybe_ws = next_ws_event(&mut ws_stream) => {
                                match maybe_ws {
                                    Some(Ok(WsEvent::AgentEvent {
                                        project_dir,
                                        thread_id,
                                        turn_id,
                                        sequence,
                                        event,
                                    })) => {
                                        if let Ok(typed_event) =
                                            serde_json::from_value::<ChatAgentEvent>(event)
                                        {
                                            push_event(
                                                &inbox_bg,
                                                &waker_bg,
                                                BridgeEvent::ChatAgentEvent {
                                                    project_dir: PathBuf::from(project_dir),
                                                    thread_id,
                                                    turn_id,
                                                    sequence,
                                                    event: typed_event,
                                                },
                                            );
                                        }
                                    }
                                    Some(Ok(WsEvent::PermissionRequest {
                                        project_dir,
                                        thread_id,
                                        turn_id,
                                        request,
                                    })) => {
                                        if let Ok(request) =
                                            serde_json::from_value::<ChatPermissionRequest>(request)
                                        {
                                            push_event(
                                                &inbox_bg,
                                                &waker_bg,
                                                BridgeEvent::ChatPermissionRequested {
                                                    project_dir: PathBuf::from(project_dir),
                                                    thread_id,
                                                    turn_id,
                                                    request,
                                                },
                                            );
                                        }
                                    }
                                    Some(Ok(WsEvent::ChatSessionConfigUpdated {
                                        project_dir,
                                        thread_id,
                                        session_config,
                                        preferences,
                                        prompt_capabilities,
                                    })) => {
                                        push_event(
                                            &inbox_bg,
                                            &waker_bg,
                                            BridgeEvent::ChatSessionConfigUpdated {
                                                project_dir: PathBuf::from(project_dir),
                                                thread_id,
                                                profile: None,
                                                session_config,
                                                preferences,
                                                prompt_capabilities,
                                            },
                                        );
                                    }
                                    Some(Ok(WsEvent::TurnReceiptUpdated {
                                        project_dir,
                                        thread_id,
                                        turn_id,
                                        snapshot_link,
                                        diff_summary,
                                    })) => {
                                        push_event(
                                            &inbox_bg,
                                            &waker_bg,
                                            BridgeEvent::ChatTurnReceiptUpdated {
                                                project_dir: PathBuf::from(project_dir),
                                                thread_id,
                                                turn_id,
                                                snapshot_link,
                                                diff_summary,
                                            },
                                        );
                                    }
                                    Some(Ok(WsEvent::SwitchProjectRequested { project_dir })) => {
                                        recent_local_tx_echoes.clear();
                                        let target_path = PathBuf::from(project_dir);
                                        let (response_ev, transport_lost) =
                                            open_and_switch_project_in_bridge(
                                                &mut conn,
                                                &paths,
                                                &target_path,
                                                &mut active_mirror,
                                                &mut ws_stream,
                                            )
                                            .await;
                                        if let Some(disconnected_reason) = transport_lost {
                                            push_event(
                                                &inbox_bg,
                                                &waker_bg,
                                                BridgeEvent::Disconnected {
                                                    reason: disconnected_reason,
                                                },
                                            );
                                        }
                                        push_event(&inbox_bg, &waker_bg, response_ev);
                                    }
                                    Some(Ok(WsEvent::ProjectsListUpdated)) => {
                                        let response_ev = refresh_projects_in_bridge(
                                            &mut conn,
                                            &paths,
                                            &active_mirror,
                                            &mut ws_stream,
                                        )
                                        .await;
                                        push_event(&inbox_bg, &waker_bg, response_ev);
                                    }
                                    Some(Ok(ws_ev)) => {
                                        if matches!(ws_ev, WsEvent::ResyncRequired { .. }) {
                                            push_event(
                                                &inbox_bg,
                                                &waker_bg,
                                                BridgeEvent::ChatEventsMissed,
                                            );
                                        }
                                        if consume_local_tx_echo(&mut recent_local_tx_echoes, &ws_ev)
                                        {
                                            // Already applied locally by the originating HTTP call.
                                        } else if let WsEvent::ExportJobEvent {
                                            project_dir,
                                            sequence: _,
                                            job,
                                        } = ws_ev
                                        {
                                            let matches_active = active_mirror.as_ref().is_some_and(
                                                |mirror| {
                                                    Path::new(&project_dir) == mirror.project_dir()
                                                },
                                            );
                                            if matches_active {
                                                push_event(
                                                    &inbox_bg,
                                                    &waker_bg,
                                                    BridgeEvent::ExportJobUpdated { job },
                                                );
                                            }
                                        } else if let WsEvent::MediaJobEvent {
                                            project_dir,
                                            sequence: _,
                                            job,
                                        } = ws_ev
                                        {
                                            let matches_active = active_mirror.as_ref().is_some_and(
                                                |mirror| {
                                                    Path::new(&project_dir) == mirror.project_dir()
                                                },
                                            );
                                            if matches_active {
                                                push_event(
                                                    &inbox_bg,
                                                    &waker_bg,
                                                    BridgeEvent::MediaJobUpdated { job },
                                                );
                                            }
                                        } else if let (Some(c), Some(mirror)) =
                                            (conn.as_ref(), active_mirror.as_mut())
                                        {
                                            match mirror.reconcile_ws_event(c, &ws_ev).await {
                                                Ok(true) => {
                                                    if ws_event_touches_media(&ws_ev)
                                                        && let Ok(status) =
                                                            c.media_status(mirror.project_dir()).await
                                                    {
                                                        mirror.set_missing_media(status.missing_media);
                                                    }
                                                    let command_registry = c
                                                        .list_commands(
                                                            Some(mirror.project_dir()),
                                                            Some(&paths.config_dir),
                                                        )
                                                        .await
                                                        .ok();
                                                    let snapshots = fetch_snapshots_best_effort(
                                                        c,
                                                        Some(mirror.project_dir()),
                                                    )
                                                    .await;
                                                    push_event(
                                                        &inbox_bg,
                                                        &waker_bg,
                                                        BridgeEvent::MirrorSynced {
                                                            mirror: mirror.clone(),
                                                            ws_live: true,
                                                            command_registry,
                                                            snapshots,
                                                            force_copy_sync: false,
                                                            transcript_cut_request_id: None,
                                                        },
                                                    );
                                                }
                                                Ok(false) => {}
                                                Err(err @ DaemonError::Transport { .. }) => {
                                                    conn = None;
                                                    ws_stream = None;
                                                    push_event(
                                                        &inbox_bg,
                                                        &waker_bg,
                                                        BridgeEvent::Disconnected {
                                                            reason: err.to_string(),
                                                        },
                                                    );
                                                }
                                                Err(_) => {}
                                            }
                                        }
                                    }
                                    Some(Err(ws_err)) => {
                                        ws_stream = None;
                                        handle_ws_disconnect(
                                            &mut conn,
                                            &paths,
                                            &mut active_mirror,
                                            &mut ws_stream,
                                            &inbox_bg,
                                            &waker_bg,
                                            ws_err.to_string(),
                                        )
                                        .await;
                                    }
                                    None => {
                                        ws_stream = None;
                                        handle_ws_disconnect(
                                            &mut conn,
                                            &paths,
                                            &mut active_mirror,
                                            &mut ws_stream,
                                            &inbox_bg,
                                            &waker_bg,
                                            "zondad WebSocket stream closed".to_string(),
                                        )
                                        .await;
                                    }
                                }
                            }
                        }
                    }
                });
            });

        let initial_event = boot_rx.and_then(|brx| brx.recv_timeout(bootstrap_timeout).ok());
        let bridge = Self {
            tx,
            inbox,
            waker,
            unanswered,
        };
        (bridge, initial_event)
    }

    /// Registers an opaque UI wake callback (wrapping the UI waker inside `shell.rs`).
    pub fn set_waker(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(cb);
        }
    }

    /// Dispatches a command asynchronously without blocking the UI thread.
    pub fn send_async(&self, cmd: BridgeCommand) {
        let _ = self.tx.send(self.request(cmd, None, None));
    }

    /// Like [`Self::send_async`], but the answer arrives as [`BridgeEvent::Reply`], so it cannot be
    /// taken for another request's. Not for commands that run as background tasks. Returns `false`
    /// when there is no bridge thread to answer.
    pub(crate) fn send_tracked(&self, request_id: u64, cmd: BridgeCommand) -> bool {
        self.tx
            .send(self.request(cmd, None, Some(request_id)))
            .is_ok()
    }

    /// Dispatches a command and waits up to `timeout` for the completion event (used in deterministic
    /// headless `--script` verification so virtual frames observe state immediately).
    pub fn send_blocking(&self, cmd: BridgeCommand, timeout: Duration) -> Option<BridgeEvent> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx.send(self.request(cmd, Some(reply_tx), None)).ok()?;
        reply_rx.recv_timeout(timeout).ok()
    }

    fn request(
        &self,
        cmd: BridgeCommand,
        caller: Option<mpsc::SyncSender<BridgeEvent>>,
        request_id: Option<u64>,
    ) -> BridgeRequest {
        let unanswered = UnansweredRequest::new(command_name(&cmd), &self.unanswered);
        BridgeRequest {
            cmd,
            reply: ReplyTo { caller, unanswered },
            request_id,
        }
    }

    /// The kinds of the requests, oldest first, whose answer has not been delivered yet. A request
    /// that starts longer work, such as an Export Job, is answered when the work has started; a
    /// voiceover or an agent check only when it is done.
    pub(crate) fn unanswered_requests(&self) -> Vec<String> {
        self.unanswered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn push_event_for_test(&self, ev: BridgeEvent) {
        push_event(&self.inbox, &self.waker, ev);
    }

    /// Whether [`Self::drain_events`] has something to return.
    pub(crate) fn has_undrained_events(&self) -> bool {
        !self
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// Drains all pending [`BridgeEvent`] updates from the background thread.
    pub fn drain_events(&self) -> Vec<BridgeEvent> {
        match self.inbox.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }
}

async fn next_ws_event(
    ws_stream: &mut Option<WsEventStream>,
) -> Option<Result<WsEvent, DaemonError>> {
    match ws_stream.as_mut() {
        Some(stream) => stream.next_event().await,
        None => std::future::pending().await,
    }
}

async fn handle_ws_disconnect(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
    inbox: &Arc<Mutex<Vec<BridgeEvent>>>,
    waker: &SharedWaker,
    disconnect_reason: String,
) {
    let Some(c) = conn.as_ref() else {
        push_event(
            inbox,
            waker,
            BridgeEvent::Disconnected {
                reason: disconnect_reason,
            },
        );
        return;
    };

    let healthy = match c.health().await {
        Ok(h) => h.status == "ok" && h.protocol_version == DAEMON_PROTOCOL_VERSION,
        Err(_) => false,
    };

    if !healthy {
        *conn = None;
        *ws_stream = None;
        push_event(
            inbox,
            waker,
            BridgeEvent::Disconnected {
                reason: disconnect_reason,
            },
        );
        return;
    }

    let ws_target = active_mirror.as_ref().map(|m| m.project_dir());
    *ws_stream = c.connect_ws(ws_target).await.ok();
    let ws_live = ws_stream.is_some();

    if let Some(mirror) = active_mirror.as_ref() {
        let project_dir = mirror.project_dir().to_path_buf();
        match ReadOnlyMirror::baseline(c, &project_dir).await {
            Ok(fresh) => {
                let command_registry = c
                    .list_commands(Some(fresh.project_dir()), Some(&paths.config_dir))
                    .await
                    .ok();
                let snapshots = fetch_snapshots_best_effort(c, Some(fresh.project_dir())).await;
                *active_mirror = Some(fresh.clone());
                push_event(
                    inbox,
                    waker,
                    BridgeEvent::MirrorSynced {
                        mirror: fresh,
                        ws_live,
                        command_registry,
                        snapshots,
                        force_copy_sync: false,
                        transcript_cut_request_id: None,
                    },
                );
                push_event(inbox, waker, BridgeEvent::ChatEventsMissed);
            }
            Err(err @ DaemonError::Transport { .. }) => {
                *conn = None;
                *ws_stream = None;
                push_event(
                    inbox,
                    waker,
                    BridgeEvent::Disconnected {
                        reason: err.to_string(),
                    },
                );
            }
            Err(_) => {
                push_event(
                    inbox,
                    waker,
                    BridgeEvent::MirrorSynced {
                        mirror: mirror.clone(),
                        ws_live,
                        command_registry: None,
                        snapshots: None,
                        force_copy_sync: false,
                        transcript_cut_request_id: None,
                    },
                );
                push_event(inbox, waker, BridgeEvent::ChatEventsMissed);
            }
        }
    } else {
        let recent_projects = c
            .list_projects(Some(&paths.config_dir))
            .await
            .map(|r| r.projects)
            .unwrap_or_default();
        let command_registry = c.list_commands(None, Some(&paths.config_dir)).await.ok();
        let (plugins_catalog, social_copy_catalog, skills_catalog) =
            match c.list_plugins_bundle(None, Some(&paths.config_dir)).await {
                Ok((bp, sc, sk)) => (Some(bp), Some(sc), Some(sk)),
                Err(_) => (None, None, None),
            };
        push_event(
            inbox,
            waker,
            BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror: None,
                ws_live,
                command_registry,
                plugins_catalog,
                social_copy_catalog,
                skills_catalog,
                snapshots: None,
            },
        );
    }
}

const MAX_LOCAL_TX_ECHOES: usize = 16;
const NO_ACTIVE_PROJECT_ERR_KEY: &str = "time-travel-err-no-active-project";

type LocalTxEcho = (PathBuf, u64, u64);

fn record_local_tx_echo(queue: &mut VecDeque<LocalTxEcho>, echo: LocalTxEcho) {
    if queue.len() >= MAX_LOCAL_TX_ECHOES {
        let _ = queue.pop_front();
    }
    queue.push_back(echo);
}

fn consume_local_tx_echo(queue: &mut VecDeque<LocalTxEcho>, ws_ev: &WsEvent) -> bool {
    let WsEvent::Diff {
        project_dir,
        base_revision,
        revision,
        ..
    } = ws_ev
    else {
        return false;
    };
    if let Some(pos) = queue.iter().position(|(echo_dir, echo_base, echo_rev)| {
        Path::new(project_dir) == echo_dir.as_path()
            && base_revision == echo_base
            && revision == echo_rev
    }) {
        let _ = queue.remove(pos);
        true
    } else {
        false
    }
}

fn ws_event_touches_media(ev: &WsEvent) -> bool {
    match ev {
        WsEvent::Diff { diff, .. } => diff_touches_media(&diff.ops),
        WsEvent::Hello { .. }
        | WsEvent::ResyncRequired { .. }
        | WsEvent::AgentEvent { .. }
        | WsEvent::PermissionRequest { .. }
        | WsEvent::ChatSessionConfigUpdated { .. }
        | WsEvent::ExportJobEvent { .. }
        | WsEvent::MediaJobEvent { .. }
        | WsEvent::SwitchProjectRequested { .. }
        | WsEvent::ProjectsListUpdated
        | WsEvent::TurnReceiptUpdated { .. } => false,
    }
}

fn diff_touches_media(ops: &[DiffOp]) -> bool {
    ops.iter().any(|op| {
        matches!(
            op,
            DiffOp::SmartMediaAdded { .. }
                | DiffOp::SmartMediaRemoved { .. }
                | DiffOp::SmartMediaUpdated { .. }
                | DiffOp::DocumentReplaced { .. }
        )
    })
}

async fn baseline_or_fallback(c: &DaemonConnection, info: ProjectInfo) -> ReadOnlyMirror {
    let canonical_dir = PathBuf::from(&info.project_dir);
    ReadOnlyMirror::baseline(c, &canonical_dir)
        .await
        .unwrap_or_else(|_| {
            let mut m = ReadOnlyMirror::from_parts(canonical_dir, info.revision, info.project);
            m.set_missing_media(info.missing_media);
            m.preload_fonts();
            m
        })
}

async fn fetch_snapshots_best_effort(
    c: &DaemonConnection,
    project_dir: Option<&Path>,
) -> Option<Vec<TimeTravelSnapshot>> {
    match project_dir {
        Some(dir) => c
            .list_time_travel_snapshots(dir)
            .await
            .ok()
            .map(|r| r.snapshots),
        None => None,
    }
}

async fn reconcile_local_tx(
    c: &DaemonConnection,
    active_mirror: &mut Option<ReadOnlyMirror>,
    project_dir: &Path,
    tx: &TxResult,
) -> Result<ReadOnlyMirror, DaemonError> {
    if let Some(mirror) = active_mirror.as_mut()
        && mirror.apply_tx_result(tx)
    {
        return Ok(mirror.clone());
    }
    let fresh = ReadOnlyMirror::baseline(c, project_dir).await?;
    *active_mirror = Some(fresh.clone());
    Ok(fresh)
}

async fn finish_project_activation_in_bridge(
    c: &DaemonConnection,
    paths: &DaemonPaths,
    info: ProjectInfo,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
) -> BridgeEvent {
    let mirror = baseline_or_fallback(c, info).await;
    *active_mirror = Some(mirror.clone());
    *ws_stream = c.connect_ws(Some(mirror.project_dir())).await.ok();
    let recent_projects = c
        .list_projects(Some(&paths.config_dir))
        .await
        .map(|r| r.projects)
        .unwrap_or_default();
    let command_registry = c
        .list_commands(
            active_mirror.as_ref().map(|m| m.project_dir()),
            Some(&paths.config_dir),
        )
        .await
        .ok();
    let (plugins_catalog, social_copy_catalog, skills_catalog) = match c
        .list_plugins_bundle(
            active_mirror.as_ref().map(|m| m.project_dir()),
            Some(&paths.config_dir),
        )
        .await
    {
        Ok((bp, sc, sk)) => (Some(bp), Some(sc), Some(sk)),
        Err(_) => (None, None, None),
    };
    let snapshots = fetch_snapshots_best_effort(c, Some(mirror.project_dir())).await;
    BridgeEvent::ProjectsUpdated {
        recent_projects,
        active_mirror: active_mirror.clone(),
        ws_live: ws_stream.is_some(),
        command_registry,
        plugins_catalog,
        social_copy_catalog,
        skills_catalog,
        snapshots,
    }
}

async fn open_and_switch_project_in_bridge(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    path: &Path,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
) -> (BridgeEvent, Option<String>) {
    let Some(c) = conn.as_ref() else {
        return (
            BridgeEvent::Disconnected {
                reason: "zondad is not connected".to_string(),
            },
            None,
        );
    };
    match c.open_project(path, Some(&paths.config_dir)).await {
        Ok(info) => (
            finish_project_activation_in_bridge(c, paths, info, active_mirror, ws_stream).await,
            None,
        ),
        Err(err) => bridge_action_error(conn, ws_stream, BridgeActionErrorKind::OpenProject, err),
    }
}

async fn refresh_projects_in_bridge(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    active_mirror: &Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
) -> BridgeEvent {
    let Some(c) = conn.as_ref() else {
        return BridgeEvent::Disconnected {
            reason: "zondad is not connected".to_string(),
        };
    };
    match c.list_projects(Some(&paths.config_dir)).await {
        Ok(reg) => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            let command_registry = c
                .list_commands(active_dir, Some(&paths.config_dir))
                .await
                .ok();
            let (plugins_catalog, social_copy_catalog, skills_catalog) = match c
                .list_plugins_bundle(active_dir, Some(&paths.config_dir))
                .await
            {
                Ok((bp, sc, sk)) => (Some(bp), Some(sc), Some(sk)),
                Err(_) => (None, None, None),
            };
            let snapshots = fetch_snapshots_best_effort(c, active_dir).await;
            BridgeEvent::ProjectsUpdated {
                recent_projects: reg.projects,
                active_mirror: active_mirror.clone(),
                ws_live: ws_stream.is_some(),
                command_registry,
                plugins_catalog,
                social_copy_catalog,
                skills_catalog,
                snapshots,
            }
        }
        Err(err) => {
            if matches!(err, DaemonError::Transport { .. }) {
                *conn = None;
                *ws_stream = None;
            }
            BridgeEvent::Disconnected {
                reason: err.to_string(),
            }
        }
    }
}

async fn handle_bridge_command(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    cmd: BridgeCommand,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
    recent_local_tx_echoes: &mut VecDeque<LocalTxEcho>,
) -> (BridgeEvent, Option<String>) {
    let Some(c) = conn.as_ref() else {
        return (
            BridgeEvent::Disconnected {
                reason: "zondad is not connected".to_string(),
            },
            None,
        );
    };

    match cmd {
        BridgeCommand::NewDefaultProject { name } => {
            match c
                .new_project(
                    &name,
                    None,
                    Some(&paths.config_dir),
                    Some(&paths.projects_dir),
                )
                .await
            {
                Ok(info) => {
                    recent_local_tx_echoes.clear();
                    (
                        finish_project_activation_in_bridge(
                            c,
                            paths,
                            info,
                            active_mirror,
                            ws_stream,
                        )
                        .await,
                        None,
                    )
                }
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::CreateProject, err)
                }
            }
        }
        BridgeCommand::OpenFolder { path } | BridgeCommand::SwitchProject { path } => {
            recent_local_tx_echoes.clear();
            open_and_switch_project_in_bridge(conn, paths, &path, active_mirror, ws_stream).await
        }
        BridgeCommand::RefreshProjects => (
            refresh_projects_in_bridge(conn, paths, active_mirror, ws_stream).await,
            None,
        ),
        BridgeCommand::FetchCommands => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            match c.list_commands(active_dir, Some(&paths.config_dir)).await {
                Ok(registry) => (BridgeEvent::CommandsLoaded { registry }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::FetchCommands, err)
                }
            }
        }
        BridgeCommand::ReloadPlugins => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            let project_dir = active_dir.map(Path::to_path_buf);
            match c
                .reload_plugins_bundle(active_dir, Some(&paths.config_dir))
                .await
            {
                Ok((catalog, social_copy_catalog, skills_catalog)) => {
                    let command_registry = c
                        .list_commands(active_dir, Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::PluginsLoaded {
                            project_dir,
                            catalog,
                            social_copy_catalog: Some(social_copy_catalog),
                            skills_catalog: Some(skills_catalog),
                            command_registry,
                        },
                        None,
                    )
                }
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::FetchPlugins,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        BridgeCommand::FetchSkills { request_gen } => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            let project_dir = active_dir.map(Path::to_path_buf);
            match c
                .list_skills(active_dir, Some(&paths.config_dir), None)
                .await
            {
                Ok(catalog) => (
                    BridgeEvent::SkillsLoaded {
                        project_dir,
                        catalog,
                        request_gen,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::FetchSkills, err)
                }
            }
        }
        BridgeCommand::ToggleSkill {
            skill_id,
            enabled,
            scope,
            request_gen,
        } => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            let project_dir = active_dir.map(Path::to_path_buf);
            match c
                .set_skill_enabled(
                    &skill_id,
                    enabled,
                    scope,
                    active_dir,
                    Some(&paths.config_dir),
                )
                .await
            {
                Ok(catalog) => (
                    BridgeEvent::SkillToggled {
                        project_dir,
                        skill_id,
                        catalog,
                        request_gen,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ToggleSkill, err)
                }
            }
        }
        BridgeCommand::FetchExternalMcpServers => {
            match c
                .list_external_mcp_servers(Some(&paths.config_dir))
                .await
            {
                Ok(resp) => (
                    BridgeEvent::ExternalMcpServersLoaded {
                        servers: resp.servers,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExternalMcp, err)
                }
            }
        }
        BridgeCommand::UpsertExternalMcpServer {
            server,
            preserve_existing_secrets,
        } => {
            match c
                .upsert_external_mcp_server_with_options(
                    &server,
                    Some(&paths.config_dir),
                    preserve_existing_secrets,
                )
                .await
            {
                Ok(resp) => (
                    BridgeEvent::ExternalMcpServerUpserted {
                        server: resp.server,
                        servers: resp.servers,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExternalMcp, err)
                }
            }
        }
        BridgeCommand::ToggleExternalMcpServer { name, enabled } => {
            match c
                .toggle_external_mcp_server(&name, enabled, Some(&paths.config_dir))
                .await
            {
                Ok(resp) => (
                    BridgeEvent::ExternalMcpServerToggled {
                        server: resp.server,
                        servers: resp.servers,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExternalMcp, err)
                }
            }
        }
        BridgeCommand::DeleteExternalMcpServer { name } => {
            match c
                .delete_external_mcp_server(&name, Some(&paths.config_dir))
                .await
            {
                Ok(resp) => (
                    BridgeEvent::ExternalMcpServerDeleted {
                        deleted: resp.deleted,
                        servers: resp.servers,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExternalMcp, err)
                }
            }
        }
        BridgeCommand::ApplyBrandKit { brand_kit_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ApplyBrandKit,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            let tx_res = c
                .apply_brand_kit(&project_dir, &brand_kit_id, Some(&paths.config_dir))
                .await;
            reconcile_local_tx_result(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                BridgeActionErrorKind::ApplyBrandKit,
                false,
                tx_res,
            )
            .await
        }
        BridgeCommand::ApplyPlatformPreset {
            composition_id,
            preset_id,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ApplyPlatformPreset,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            let tx_res = c
                .apply_platform_preset(
                    &project_dir,
                    &composition_id,
                    &preset_id,
                    Some(&paths.config_dir),
                )
                .await;
            reconcile_local_tx_result(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                BridgeActionErrorKind::ApplyPlatformPreset,
                false,
                tx_res,
            )
            .await
        }
        BridgeCommand::InstantiateCopyTemplate {
            deliverable_id,
            template_id,
            copy_doc_id,
            language,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::InstantiateCopyTemplate,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            let tx_res = c
                .instantiate_copy_template(
                    &project_dir,
                    &deliverable_id,
                    &template_id,
                    copy_doc_id.as_deref(),
                    language.as_deref(),
                    Some(&paths.config_dir),
                )
                .await;
            reconcile_local_tx_result(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                BridgeActionErrorKind::InstantiateCopyTemplate,
                true,
                tx_res,
            )
            .await
        }
        BridgeCommand::Undo | BridgeCommand::Redo => {
            let is_undo = matches!(cmd, BridgeCommand::Undo);
            let err_kind = if is_undo {
                BridgeActionErrorKind::Undo
            } else {
                BridgeActionErrorKind::Redo
            };
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: err_kind,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };

            let res = if is_undo {
                c.undo(&project_dir).await
            } else {
                c.redo(&project_dir).await
            };

            match res {
                Ok(tx) => {
                    let mut fresh_mirror =
                        match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                            Ok(m) => m,
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    err_kind,
                                    baseline_err,
                                );
                            }
                        };
                    if diff_touches_media(&tx.diff.ops)
                        && let Ok(status) = c.media_status(&project_dir).await
                    {
                        fresh_mirror.set_missing_media(status.missing_media.clone());
                        if let Some(m) = active_mirror.as_mut() {
                            m.set_missing_media(status.missing_media);
                        }
                    }
                    record_local_tx_echo(
                        recent_local_tx_echoes,
                        (project_dir.clone(), tx.base_revision, tx.revision),
                    );
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::MirrorSynced {
                            mirror: fresh_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            snapshots: None,
                            force_copy_sync: true,
                            transcript_cut_request_id: None,
                        },
                        None,
                    )
                }
                Err(err) => bridge_action_error(conn, ws_stream, err_kind, err),
            }
        }
        BridgeCommand::DispatchTx { transaction } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Transaction,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            let tx_res = c.dispatch_tx(&project_dir, &transaction).await;
            reconcile_local_tx_result(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                BridgeActionErrorKind::Transaction,
                false,
                tx_res,
            )
            .await
        }
        BridgeCommand::DispatchTranscriptCut {
            project_dir,
            transaction,
        } => {
            dispatch_transcript_cut_cmd(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                project_dir,
                transaction,
                None,
            )
            .await
        }
        BridgeCommand::DispatchTranscriptCutTracked {
            project_dir,
            transaction,
            request_id,
        } => {
            dispatch_transcript_cut_cmd(
                conn,
                paths,
                active_mirror,
                ws_stream,
                recent_local_tx_echoes,
                project_dir,
                transaction,
                Some(request_id),
            )
            .await
        }
        BridgeCommand::FetchSnapshots => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::FetchSnapshots,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.list_time_travel_snapshots(&project_dir).await {
                Ok(resp) => (
                    BridgeEvent::SnapshotsLoaded {
                        project_dir: PathBuf::from(resp.project_dir),
                        snapshots: resp.snapshots,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::FetchSnapshots, err)
                }
            }
        }
        BridgeCommand::CreateSnapshot { label } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::CreateSnapshot,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.create_time_travel_snapshot(&project_dir, &label).await {
                Ok(resp) => (
                    BridgeEvent::SnapshotCreated {
                        project_dir: PathBuf::from(resp.project_dir),
                        snapshot: resp.snapshot,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::CreateSnapshot, err)
                }
            }
        }
        BridgeCommand::RestoreSnapshot { snapshot_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::RestoreSnapshot,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .restore_time_travel_snapshot(&project_dir, &snapshot_id)
                .await
            {
                Ok(tx) => {
                    let mut synced_mirror =
                        match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                            Ok(fresh) => fresh,
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    BridgeActionErrorKind::RestoreSnapshot,
                                    baseline_err,
                                );
                            }
                        };
                    if diff_touches_media(&tx.diff.ops)
                        && let Ok(status) = c.media_status(&project_dir).await
                    {
                        synced_mirror.set_missing_media(status.missing_media.clone());
                        if let Some(m) = active_mirror.as_mut() {
                            m.set_missing_media(status.missing_media);
                        }
                    }
                    record_local_tx_echo(
                        recent_local_tx_echoes,
                        (project_dir.clone(), tx.base_revision, tx.revision),
                    );
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::SnapshotRestored {
                            mirror: synced_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            snapshot_id,
                        },
                        None,
                    )
                }
                Err(err) => bridge_action_error(
                    conn,
                    ws_stream,
                    BridgeActionErrorKind::RestoreSnapshot,
                    err,
                ),
            }
        }
        BridgeCommand::RenderSnapshotFrame {
            snapshot_id,
            deliverable_id,
            target,
        } => (
            run_render_snapshot_frame_task(
                Some(c),
                active_mirror.as_ref().map(|m| m.project_dir().to_path_buf()),
                snapshot_id,
                deliverable_id,
                target,
                None,
            )
            .await,
            None,
        ),
        BridgeCommand::UndoChatTurn {
            thread_id,
            turn_id,
            pre_revision,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::UndoChatTurn,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.undo_chat_turn(&project_dir, &thread_id, &turn_id).await {
                Ok(tx) => {
                    let mut synced_mirror =
                        match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                            Ok(fresh) => fresh,
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    BridgeActionErrorKind::UndoChatTurn,
                                    baseline_err,
                                );
                            }
                        };
                    if diff_touches_media(&tx.diff.ops)
                        && let Ok(status) = c.media_status(&project_dir).await
                    {
                        synced_mirror.set_missing_media(status.missing_media.clone());
                        if let Some(m) = active_mirror.as_mut() {
                            m.set_missing_media(status.missing_media);
                        }
                    }
                    record_local_tx_echo(
                        recent_local_tx_echoes,
                        (project_dir.clone(), tx.base_revision, tx.revision),
                    );
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::ChatTurnUndone {
                            mirror: synced_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            thread_id,
                            turn_id,
                            restored_revision: pre_revision,
                        },
                        None,
                    )
                }
                Err(err) => bridge_action_error(
                    conn,
                    ws_stream,
                    BridgeActionErrorKind::UndoChatTurn,
                    err,
                ),
            }
        }
        BridgeCommand::StartExportJob {
            deliverable_id,
            format,
            output_name,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ExportJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .start_export(
                    &project_dir,
                    &deliverable_id,
                    Some(format),
                    output_name.as_deref(),
                )
                .await
            {
                Ok(job) => (BridgeEvent::ExportJobUpdated { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExportJob, err)
                }
            }
        }
        BridgeCommand::CancelExportJob { job_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ExportJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.cancel_export(&project_dir, &job_id).await {
                Ok(job) => (BridgeEvent::ExportJobUpdated { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExportJob, err)
                }
            }
        }
        BridgeCommand::ListExportJobs => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ExportJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.list_exports(&project_dir).await {
                Ok(jobs) => (BridgeEvent::ExportJobsLoaded { jobs }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ExportJob, err)
                }
            }
        }
        BridgeCommand::LoadChatState {
            locale,
            preferred_thread_id,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                let active_skills = c
                    .list_active_skills(None, Some(&paths.config_dir), Some(&locale))
                    .await
                    .unwrap_or_default();
                return (BridgeEvent::ActiveSkillsLoaded { active_skills }, None);
            };

            let mut error = None;
            let listing = match c.chat_listing(&project_dir).await {
                Ok(listing) => Some(listing),
                Err(err @ DaemonError::Transport { .. }) => {
                    return bridge_action_error(conn, ws_stream, BridgeActionErrorKind::Chat, err);
                }
                Err(err) => {
                    error = Some(err.to_string());
                    None
                }
            };
            let is_listed =
                |id: &str| listing.as_ref().is_none_or(|l| l.threads.iter().any(|t| t.id == id));
            let wanted = match preferred_thread_id {
                Some(preferred) => Some(preferred).filter(|id| is_listed(id)),
                None => listing
                    .as_ref()
                    .and_then(|l| l.threads.first())
                    .map(|first| first.id.clone()),
            };
            let active_thread = match wanted {
                Some(id) => match c.chat_snapshot(&project_dir, &id).await {
                    Ok(snapshot) => Some(snapshot),
                    Err(err @ DaemonError::Transport { .. }) => {
                        return bridge_action_error(
                            conn,
                            ws_stream,
                            BridgeActionErrorKind::Chat,
                            err,
                        );
                    }
                    Err(err) => {
                        error.get_or_insert_with(|| err.to_string());
                        None
                    }
                },
                None => None,
            };

            let active_skills = c
                .list_active_skills(Some(&project_dir), Some(&paths.config_dir), Some(&locale))
                .await
                .unwrap_or_default();

            (
                BridgeEvent::ChatStateLoaded {
                    project_dir,
                    listing,
                    active_thread,
                    active_skills,
                    error,
                },
                None,
            )
        }
        BridgeCommand::SelectChatThread { thread_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            match c.chat_snapshot(&project_dir, &thread_id).await {
                Ok(snapshot) => {
                    let listing = c.chat_listing(&project_dir).await.ok();
                    (
                        BridgeEvent::ChatThreadSelected {
                            project_dir,
                            snapshot,
                            listing,
                        },
                        None,
                    )
                }
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        BridgeCommand::RefreshChatThread { thread_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            let (result, transport_lost) = match c.chat_snapshot(&project_dir, &thread_id).await {
                Ok(snapshot) => (Ok(snapshot), None),
                Err(err) => {
                    let (reason, transport_lost) =
                        record_transport_disconnect(conn, ws_stream, &err);
                    (Err(reason), transport_lost)
                }
            };
            (
                BridgeEvent::ChatThreadRefreshed {
                    project_dir,
                    thread_id,
                    result,
                },
                transport_lost,
            )
        }
        BridgeCommand::StartChatThread {
            profile,
            thread_id,
            title,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            match c
                .start_chat(
                    &project_dir,
                    profile,
                    thread_id.as_deref(),
                    title.as_deref(),
                )
                .await
            {
                Ok(thread) => {
                    let listing = c.chat_listing(&project_dir).await.ok();
                    (
                        BridgeEvent::ChatThreadSelected {
                            project_dir,
                            snapshot: ChatThreadSnapshot {
                                thread,
                                live_sequence: None,
                            },
                            listing,
                        },
                        None,
                    )
                }
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        BridgeCommand::SendChatPrompt {
            existing_thread_id,
            create_thread_id,
            profile,
            prompt,
            attachments,
            workspace_context,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };

            let thread_res = if let Some(tid) = existing_thread_id.as_deref() {
                c.get_chat(&project_dir, tid).await
            } else {
                match c
                    .start_chat(&project_dir, profile, create_thread_id.as_deref(), None)
                    .await
                {
                    Ok(thread) => Ok(thread),
                    Err(DaemonError::HttpStatus { status: 409, .. }) => {
                        match create_thread_id.as_deref() {
                            Some(tid) => c.get_chat(&project_dir, tid).await,
                            None => Err(DaemonError::HttpStatus {
                                status: 409,
                                message: "chat thread already exists".to_string(),
                            }),
                        }
                    }
                    Err(err) => Err(err),
                }
            };

            let thread = match thread_res {
                Ok(t) => t,
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    return (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    );
                }
            };

            match c
                .send_chat_prompt_with_context_and_attachments(
                    &project_dir,
                    &thread.id,
                    &prompt,
                    Some(profile),
                    attachments,
                    workspace_context.map(|context| *context),
                )
                .await
            {
                Ok(ack) => {
                    // Re-read the thread after the daemon persisted the new turn so the pane
                    // receives the saved attachment metadata alongside the optimistic turn.
                    let snapshot = c
                        .chat_snapshot(&project_dir, &ack.thread_id)
                        .await
                        .unwrap_or(ChatThreadSnapshot {
                            thread,
                            live_sequence: None,
                        });
                    let listing = c.chat_listing(&project_dir).await.ok();
                    (
                        BridgeEvent::ChatPromptSubmitted {
                            project_dir,
                            snapshot,
                            listing,
                            ack,
                            prompt,
                        },
                        None,
                    )
                }
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        // The bridge loop runs these on their own task (`spawn_chat_agent_task`); answering
        // them here as well keeps this function total for callers that hand it any command.
        BridgeCommand::CheckChatAgent { profile } => (
            run_chat_agent_task(
                Some(c),
                active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
                profile,
                ChatAgentTask::Check,
            )
            .await,
            None,
        ),
        BridgeCommand::InstallChatAgent { profile } => (
            run_chat_agent_task(
                Some(c),
                active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
                profile,
                ChatAgentTask::Install,
            )
            .await,
            None,
        ),
        BridgeCommand::SetChatConfig {
            thread_id,
            profile,
            config_id,
            value,
            fallback_permission_policy,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ChatConfig,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            if let Err(err) = ensure_chat_thread(c, &project_dir, profile, &thread_id).await {
                return bridge_action_error(
                    conn,
                    ws_stream,
                    BridgeActionErrorKind::ChatConfig,
                    err,
                );
            }
            match c
                .set_chat_config(
                    &project_dir,
                    &thread_id,
                    config_id.as_deref(),
                    value.as_deref(),
                    fallback_permission_policy,
                    Some(profile),
                )
                .await
            {
                Ok(resp) => (
                    BridgeEvent::ChatSessionConfigUpdated {
                        project_dir,
                        thread_id: resp.thread_id,
                        profile: Some(profile),
                        session_config: resp.session_config,
                        preferences: resp.preferences,
                        prompt_capabilities: resp.prompt_capabilities,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ChatConfig, err)
                }
            }
        }
        BridgeCommand::CancelChatTurn { thread_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            match c.cancel_chat_turn(&project_dir, &thread_id).await {
                Ok(cancelled) => (
                    BridgeEvent::ChatCancelAck {
                        project_dir,
                        thread_id,
                        cancelled,
                    },
                    None,
                ),
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        BridgeCommand::AnswerChatPermission {
            thread_id,
            request_id,
            option_id,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::Chat,
                        reason: "no active project".to_string(),
                    },
                    None,
                );
            };
            match c
                .answer_chat_permission(&project_dir, &thread_id, &request_id, option_id.as_deref())
                .await
            {
                Ok(answered) => (
                    BridgeEvent::ChatPermissionAnswered {
                        project_dir,
                        thread_id,
                        request_id,
                        answered,
                    },
                    None,
                ),
                Err(err) => {
                    let reason = err.to_string();
                    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
                        *conn = None;
                        *ws_stream = None;
                        Some(reason.clone())
                    } else {
                        None
                    };
                    (
                        BridgeEvent::ActionError {
                            kind: BridgeActionErrorKind::Chat,
                            reason,
                        },
                        transport_lost,
                    )
                }
            }
        }
        BridgeCommand::RefreshActiveSkills { locale } => {
            let active_dir = active_mirror.as_ref().map(|m| m.project_dir());
            let active_skills = c
                .list_active_skills(active_dir, Some(&paths.config_dir), Some(&locale))
                .await
                .unwrap_or_default();
            (BridgeEvent::ActiveSkillsLoaded { active_skills }, None)
        }
        BridgeCommand::ImportMedia { source_path } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ImportMedia,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .import_media(&project_dir, &source_path, None, None, false)
                .await
            {
                Ok(resp) => {
                    let tx = TxResult {
                        project_dir: resp.project_dir.clone(),
                        base_revision: resp.base_revision,
                        revision: resp.revision,
                        diff: resp.diff,
                    };
                    let mut synced_mirror =
                        match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                            Ok(fresh) => fresh,
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    BridgeActionErrorKind::ImportMedia,
                                    baseline_err,
                                );
                            }
                        };
                    synced_mirror.set_missing_media(resp.missing_media.clone());
                    if let Some(m) = active_mirror.as_mut() {
                        m.set_missing_media(resp.missing_media);
                    }
                    record_local_tx_echo(
                        recent_local_tx_echoes,
                        (project_dir.clone(), tx.base_revision, tx.revision),
                    );
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::MediaImported {
                            mirror: synced_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            media: resp.media,
                        },
                        None,
                    )
                }
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::ImportMedia, err)
                }
            }
        }
        BridgeCommand::RelinkMissingMedia {
            search_dir,
            require_checksum_match,
        } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::RelinkMedia,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            // Support either a directory scan or a direct candidate file path when a single
            // missing media item is active.
            let single_file_target = fs::symlink_metadata(&search_dir)
                .ok()
                .filter(|m| m.is_file() && !m.file_type().is_symlink())
                .and_then(|_| {
                    let missing = active_mirror.as_ref()?.missing_media();
                    if missing.len() == 1 {
                        missing.first().map(|m| m.media_id.clone())
                    } else {
                        None
                    }
                });
            let relink_res = if let Some(media_id) = single_file_target {
                c.relink_media(
                    &project_dir,
                    Some(&media_id),
                    Some(&search_dir),
                    None,
                    require_checksum_match,
                )
                .await
            } else {
                c.relink_media(
                    &project_dir,
                    None,
                    None,
                    Some(&search_dir),
                    require_checksum_match,
                )
                .await
            };
            match relink_res {
                Ok(resp) => {
                    let mut synced_mirror = if let Some(diff) = resp.diff {
                        let tx = TxResult {
                            project_dir: resp.project_dir.clone(),
                            base_revision: resp.base_revision,
                            revision: resp.revision,
                            diff,
                        };
                        let fresh =
                            match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                                Ok(m) => m,
                                Err(baseline_err) => {
                                    return bridge_action_error(
                                        conn,
                                        ws_stream,
                                        BridgeActionErrorKind::RelinkMedia,
                                        baseline_err,
                                    );
                                }
                            };
                        record_local_tx_echo(
                            recent_local_tx_echoes,
                            (project_dir.clone(), tx.base_revision, tx.revision),
                        );
                        fresh
                    } else if let Some(m) = active_mirror.clone() {
                        m
                    } else {
                        match ReadOnlyMirror::baseline(c, &project_dir).await {
                            Ok(fresh) => {
                                *active_mirror = Some(fresh.clone());
                                fresh
                            }
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    BridgeActionErrorKind::RelinkMedia,
                                    baseline_err,
                                );
                            }
                        }
                    };
                    let remaining_missing_count = resp.missing_media.len();
                    synced_mirror.set_missing_media(resp.missing_media.clone());
                    if let Some(m) = active_mirror.as_mut() {
                        m.set_missing_media(resp.missing_media);
                    }
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::MediaRelinked {
                            mirror: synced_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            relinked_count: resp.relinked.len(),
                            remaining_missing_count,
                        },
                        None,
                    )
                }
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::RelinkMedia, err)
                }
            }
        }
        BridgeCommand::ConsolidateMedia { media_ids } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::ConsolidateMedia,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.consolidate_media(&project_dir, &media_ids).await {
                Ok(resp) => {
                    let mut synced_mirror = if let Some(diff) = resp.diff {
                        let tx = TxResult {
                            project_dir: resp.project_dir.clone(),
                            base_revision: resp.base_revision,
                            revision: resp.revision,
                            diff,
                        };
                        let fresh =
                            match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                                Ok(m) => m,
                                Err(baseline_err) => {
                                    return bridge_action_error(
                                        conn,
                                        ws_stream,
                                        BridgeActionErrorKind::ConsolidateMedia,
                                        baseline_err,
                                    );
                                }
                            };
                        record_local_tx_echo(
                            recent_local_tx_echoes,
                            (project_dir.clone(), tx.base_revision, tx.revision),
                        );
                        fresh
                    } else if let Some(m) = active_mirror.clone() {
                        m
                    } else {
                        match ReadOnlyMirror::baseline(c, &project_dir).await {
                            Ok(fresh) => {
                                *active_mirror = Some(fresh.clone());
                                fresh
                            }
                            Err(baseline_err) => {
                                return bridge_action_error(
                                    conn,
                                    ws_stream,
                                    BridgeActionErrorKind::ConsolidateMedia,
                                    baseline_err,
                                );
                            }
                        }
                    };
                    if let Ok(status) = c.media_status(&project_dir).await {
                        synced_mirror.set_missing_media(status.missing_media.clone());
                        if let Some(m) = active_mirror.as_mut() {
                            m.set_missing_media(status.missing_media);
                        }
                    }
                    let command_registry = c
                        .list_commands(Some(&project_dir), Some(&paths.config_dir))
                        .await
                        .ok();
                    (
                        BridgeEvent::MediaConsolidated {
                            mirror: synced_mirror,
                            ws_live: ws_stream.is_some(),
                            command_registry,
                            consolidated_count: resp.consolidated.len(),
                            already_local_count: resp.already_local_count,
                        },
                        None,
                    )
                }
                Err(err) => bridge_action_error(
                    conn,
                    ws_stream,
                    BridgeActionErrorKind::ConsolidateMedia,
                    err,
                ),
            }
        }
        BridgeCommand::ListSecrets => match c.list_secrets(Some(&paths.config_dir)).await {
            Ok(secrets) => (BridgeEvent::SecretsLoaded { secrets }, None),
            Err(err) => bridge_action_error(conn, ws_stream, BridgeActionErrorKind::Secrets, err),
        },
        BridgeCommand::SetSecret { key, value } => {
            match c
                .set_secret(&key, value.as_str(), Some(&paths.config_dir))
                .await
            {
                Ok(secrets) => (BridgeEvent::SecretSaved { key, secrets }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::Secrets, err)
                }
            }
        }
        BridgeCommand::DeleteSecret { key } => {
            match c.delete_secret(&key, Some(&paths.config_dir)).await {
                Ok((deleted, secrets)) => (
                    BridgeEvent::SecretDeleted {
                        key,
                        deleted,
                        secrets,
                    },
                    None,
                ),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::Secrets, err)
                }
            }
        }
        BridgeCommand::ListMediaJobs => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.list_media_jobs(&project_dir).await {
                Ok(jobs) => (BridgeEvent::MediaJobsLoaded { jobs }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::CancelMediaJob { job_id } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c.cancel_media_job(&project_dir, &job_id).await {
                Ok(job) => (BridgeEvent::MediaJobUpdated { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::StartMatteSegmentJob { request } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            if let Err(err) = request.validate() {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: err.to_string(),
                    },
                    None,
                );
            }
            match c
                .start_matte_segment_job(&project_dir, &request, Some(&paths.config_dir))
                .await
            {
                Ok(job) => (BridgeEvent::MediaJobUpdated { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::ListMediaTools => {
            let project_dir = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf());
            match c
                .list_media_tools(project_dir.as_deref(), Some(&paths.config_dir))
                .await
            {
                Ok(tools) => (BridgeEvent::MediaToolsLoaded { tools }, None),
                Err(err) => bridge_action_error(
                    conn,
                    ws_stream,
                    BridgeActionErrorKind::ListMediaTools,
                    err,
                ),
            }
        }
        BridgeCommand::StartImageGen { request } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .start_image_gen(&project_dir, &request, Some(&paths.config_dir))
                .await
            {
                Ok(job) => (BridgeEvent::ImageGenStarted { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::StartInpaintEdit { request } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .start_inpaint_job(&project_dir, &request, Some(&paths.config_dir))
                .await
            {
                Ok(job) => (BridgeEvent::MediaJobUpdated { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::StartVideoGen { request } => {
            let Some(project_dir) = active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
            else {
                return (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                );
            };
            match c
                .start_video_gen(&project_dir, &request, Some(&paths.config_dir))
                .await
            {
                Ok(job) => (BridgeEvent::VideoGenStarted { job }, None),
                Err(err) => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, err)
                }
            }
        }
        BridgeCommand::AudioSynth { .. } | BridgeCommand::AudioSynthTracked { .. } => {
            // Handled asynchronously via `spawn_audio_synth_task` in the bridge select loop so
            // long-running TTS synthesis never stalls WebSocket progress events or `CancelMediaJob`.
            (
                BridgeEvent::ActionError {
                    kind: BridgeActionErrorKind::MediaJob,
                    reason: "audio_synth command must execute on background task".to_string(),
                },
                None,
            )
        }
    }
}

struct AudioSynthTaskCompletion {
    project_dir: Option<PathBuf>,
    tracked_id: Option<u64>,
    outcome: Result<AudioSynthResponse, DaemonError>,
    reply: ReplyTo,
}

/// Runs `POST /v1/media-tools/audio-synth` on its own background Tokio task so the single-task
/// bridge loop stays responsive to WebSocket `MediaJobEvent` progress updates and `CancelMediaJob`.
fn spawn_audio_synth_task(
    conn: Option<DaemonConnection>,
    project_dir: Option<PathBuf>,
    tracked_id: Option<u64>,
    config_dir: PathBuf,
    request: AudioSynthRequest,
    done_tx: tokio_mpsc::UnboundedSender<AudioSynthTaskCompletion>,
    reply: ReplyTo,
) {
    tokio::spawn(async move {
        let outcome = match (conn, project_dir.as_deref()) {
            (Some(c), Some(dir)) => c.audio_synth(dir, &request, Some(&config_dir)).await,
            (None, _) => Err(DaemonError::MirrorApply {
                reason: "skills-err-disconnected".to_string(),
            }),
            (_, None) => Err(DaemonError::MirrorApply {
                reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
            }),
        };
        let _ = done_tx.send(AudioSynthTaskCompletion {
            project_dir,
            tracked_id,
            outcome,
            reply,
        });
    });
}

fn scope_audio_synth_error(
    ev: BridgeEvent,
    project_dir: Option<&Path>,
    tracked_id: Option<u64>,
) -> BridgeEvent {
    match (ev, tracked_id, project_dir) {
        (BridgeEvent::ActionError { reason, .. }, Some(request_id), Some(dir)) => {
            BridgeEvent::AudioSynthFailed {
                project_dir: dir.to_path_buf(),
                request_id,
                reason,
            }
        }
        (other, _, _) => other,
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_audio_synth_task(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    project_dir: Option<PathBuf>,
    tracked_id: Option<u64>,
    has_reply: bool,
    outcome: Result<AudioSynthResponse, DaemonError>,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
    recent_local_tx_echoes: &mut VecDeque<LocalTxEcho>,
) -> (Option<BridgeEvent>, Option<String>) {
    let is_still_active = project_dir.as_deref().is_some_and(|dir| {
        active_mirror
            .as_ref()
            .is_some_and(|m| m.project_dir() == dir)
    });
    match outcome {
        Ok(resp) => {
            let Some(project_dir) = project_dir else {
                return (
                    Some(BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    }),
                    None,
                );
            };
            // Skip stale baseline/command fetches when the user already switched projects and no
            // blocking caller is awaiting a direct reply, preventing wasted I/O or connection churn.
            if !is_still_active && !has_reply {
                return (None, None);
            }
            let Some(c) = conn.as_ref() else {
                let ev = scope_audio_synth_error(
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason: "skills-err-disconnected".to_string(),
                    },
                    Some(project_dir.as_path()),
                    tracked_id,
                );
                return (Some(ev), None);
            };
            let tx = TxResult {
                project_dir: resp.project_dir.clone(),
                base_revision: resp.base_revision,
                revision: resp.revision,
                diff: resp.diff,
            };
            let synced_mirror = if is_still_active {
                match reconcile_local_tx(c, active_mirror, &project_dir, &tx).await {
                    Ok(fresh) => fresh,
                    Err(baseline_err) => {
                        let (ev, lost) = bridge_action_error(
                            conn,
                            ws_stream,
                            BridgeActionErrorKind::MediaJob,
                            baseline_err,
                        );
                        return (
                            Some(scope_audio_synth_error(
                                ev,
                                Some(project_dir.as_path()),
                                tracked_id,
                            )),
                            lost,
                        );
                    }
                }
            } else {
                match ReadOnlyMirror::baseline(c, &project_dir).await {
                    Ok(fresh) => fresh,
                    Err(baseline_err) => {
                        let (ev, lost) = bridge_action_error(
                            conn,
                            ws_stream,
                            BridgeActionErrorKind::MediaJob,
                            baseline_err,
                        );
                        return (
                            Some(scope_audio_synth_error(
                                ev,
                                Some(project_dir.as_path()),
                                tracked_id,
                            )),
                            lost,
                        );
                    }
                }
            };
            record_local_tx_echo(
                recent_local_tx_echoes,
                (project_dir.clone(), tx.base_revision, tx.revision),
            );
            let command_registry = c
                .list_commands(Some(&project_dir), Some(&paths.config_dir))
                .await
                .ok();
            (
                Some(BridgeEvent::AudioSynthCompleted {
                    mirror: synced_mirror,
                    ws_live: ws_stream.is_some(),
                    command_registry,
                    result: resp.result,
                    request_id: tracked_id,
                }),
                None,
            )
        }
        Err(err) => {
            let clean_reason = match &err {
                DaemonError::MirrorApply { reason } => reason.clone(),
                _ => err.to_string(),
            };
            if !is_still_active && !has_reply {
                let maybe_ev = match (tracked_id, project_dir) {
                    (Some(request_id), Some(dir)) => Some(BridgeEvent::AudioSynthFailed {
                        project_dir: dir,
                        request_id,
                        reason: clean_reason,
                    }),
                    _ => None,
                };
                return (maybe_ev, None);
            }
            let (ev, lost) = match err {
                DaemonError::MirrorApply { reason } => (
                    BridgeEvent::ActionError {
                        kind: BridgeActionErrorKind::MediaJob,
                        reason,
                    },
                    None,
                ),
                other => {
                    bridge_action_error(conn, ws_stream, BridgeActionErrorKind::MediaJob, other)
                }
            };
            (
                Some(scope_audio_synth_error(
                    ev,
                    project_dir.as_deref(),
                    tracked_id,
                )),
                lost,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_transcript_cut_cmd(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
    recent_local_tx_echoes: &mut VecDeque<LocalTxEcho>,
    project_dir: PathBuf,
    transaction: Transaction,
    tracked_id: Option<u64>,
) -> (BridgeEvent, Option<String>) {
    let make_cut_err = |reason: String| match tracked_id {
        Some(request_id) => BridgeEvent::TranscriptCutFailed {
            project_dir: project_dir.clone(),
            request_id,
            reason,
        },
        None => BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::TranscriptCut,
            reason,
        },
    };
    let Some(c) = conn.as_ref() else {
        return (
            BridgeEvent::Disconnected {
                reason: "zondad is not connected".to_string(),
            },
            None,
        );
    };
    let Some(active_dir) = active_mirror
        .as_ref()
        .map(|m| m.project_dir().to_path_buf())
    else {
        return (make_cut_err(NO_ACTIVE_PROJECT_ERR_KEY.to_string()), None);
    };
    if active_dir != project_dir {
        return (
            make_cut_err("transcript-err-stale-project".to_string()),
            None,
        );
    }
    let tx_res = c.dispatch_tx(&active_dir, &transaction).await;
    let (ev, transport_lost) = reconcile_local_tx_result(
        conn,
        paths,
        active_mirror,
        ws_stream,
        recent_local_tx_echoes,
        BridgeActionErrorKind::TranscriptCut,
        false,
        tx_res,
    )
    .await;
    let tagged_ev = match (ev, tracked_id) {
        (
            BridgeEvent::MirrorSynced {
                mirror,
                ws_live,
                command_registry,
                snapshots,
                force_copy_sync,
                transcript_cut_request_id: _,
            },
            req_id,
        ) => BridgeEvent::MirrorSynced {
            mirror,
            ws_live,
            command_registry,
            snapshots,
            force_copy_sync,
            transcript_cut_request_id: req_id,
        },
        (BridgeEvent::ActionError { reason, .. }, Some(request_id)) => {
            BridgeEvent::TranscriptCutFailed {
                project_dir,
                request_id,
                reason,
            }
        }
        (other, _) => other,
    };
    (tagged_ev, transport_lost)
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_local_tx_result(
    conn: &mut Option<DaemonConnection>,
    paths: &DaemonPaths,
    active_mirror: &mut Option<ReadOnlyMirror>,
    ws_stream: &mut Option<WsEventStream>,
    recent_local_tx_echoes: &mut VecDeque<LocalTxEcho>,
    error_kind: BridgeActionErrorKind,
    force_copy_sync: bool,
    tx_res: Result<TxResponse, DaemonError>,
) -> (BridgeEvent, Option<String>) {
    let Some(c) = conn.as_ref() else {
        return (
            BridgeEvent::Disconnected {
                reason: "zondad is not connected".to_string(),
            },
            None,
        );
    };
    match tx_res {
        Ok(tx_resp) => {
            let ws_ev = WsEvent::Diff {
                project_dir: tx_resp.project_dir.clone(),
                base_revision: tx_resp.base_revision,
                revision: tx_resp.revision,
                diff: tx_resp.diff,
            };
            if let Some(mirror) = active_mirror.as_mut() {
                match mirror.reconcile_ws_event(c, &ws_ev).await {
                    Ok(_) => {
                        if ws_event_touches_media(&ws_ev)
                            && let Ok(status) = c.media_status(mirror.project_dir()).await
                        {
                            mirror.set_missing_media(status.missing_media);
                        }
                        record_local_tx_echo(
                            recent_local_tx_echoes,
                            (
                                mirror.project_dir().to_path_buf(),
                                tx_resp.base_revision,
                                tx_resp.revision,
                            ),
                        );
                        let command_registry = c
                            .list_commands(Some(mirror.project_dir()), Some(&paths.config_dir))
                            .await
                            .ok();
                        (
                            BridgeEvent::MirrorSynced {
                                mirror: mirror.clone(),
                                ws_live: ws_stream.is_some(),
                                command_registry,
                                snapshots: None,
                                force_copy_sync,
                                transcript_cut_request_id: None,
                            },
                            None,
                        )
                    }
                    Err(err) => bridge_action_error(conn, ws_stream, error_kind, err),
                }
            } else {
                (
                    BridgeEvent::ActionError {
                        kind: error_kind,
                        reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
                    },
                    None,
                )
            }
        }
        Err(err) => bridge_action_error(conn, ws_stream, error_kind, err),
    }
}

fn record_transport_disconnect(
    conn: &mut Option<DaemonConnection>,
    ws_stream: &mut Option<WsEventStream>,
    err: &DaemonError,
) -> (String, Option<String>) {
    let reason = err.to_string();
    let transport_lost = if matches!(err, DaemonError::Transport { .. }) {
        *conn = None;
        *ws_stream = None;
        Some(reason.clone())
    } else {
        None
    };
    (reason, transport_lost)
}

fn bridge_action_error(
    conn: &mut Option<DaemonConnection>,
    ws_stream: &mut Option<WsEventStream>,
    kind: BridgeActionErrorKind,
    err: DaemonError,
) -> (BridgeEvent, Option<String>) {
    let (reason, transport_lost) = record_transport_disconnect(conn, ws_stream, &err);
    (BridgeEvent::ActionError { kind, reason }, transport_lost)
}

fn deliver_boot_event(
    slot: &mut Option<mpsc::SyncSender<BridgeEvent>>,
    inbox: &Arc<Mutex<Vec<BridgeEvent>>>,
    waker: &SharedWaker,
    ev: BridgeEvent,
) {
    if let Some(btx) = slot.take() {
        match btx.try_send(ev) {
            Ok(()) => return,
            Err(mpsc::TrySendError::Full(unsent))
            | Err(mpsc::TrySendError::Disconnected(unsent)) => {
                push_event(inbox, waker, unsent);
                return;
            }
        }
    }
    push_event(inbox, waker, ev);
}

/// What the bridge asks the daemon to do about an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatAgentTask {
    /// Launch it and see whether it answers.
    Check,
    /// Install it into Zonda's own folder first.
    Install,
}

const MAX_CONCURRENT_SNAPSHOT_RENDERS: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SnapshotRenderScope {
    project_dir: Option<PathBuf>,
    deliverable_id: String,
    target: SnapshotRenderTarget,
}

#[derive(Clone)]
struct SnapshotRenderCancelGuard {
    cancelled: Arc<AtomicBool>,
    generation: u64,
    latest_generation: Arc<AtomicU64>,
}

impl SnapshotRenderCancelGuard {
    fn is_cancelled(&self) -> bool {
        if self.cancelled.load(Ordering::Acquire) {
            return true;
        }
        let head = self.latest_generation.load(Ordering::Acquire);
        head.saturating_sub(self.generation) >= MAX_CONCURRENT_SNAPSHOT_RENDERS as u64
    }
}

struct ActiveSnapshotRender {
    scope: SnapshotRenderScope,
    snapshot_id: String,
    cancelled: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

impl ActiveSnapshotRender {
    fn cancel_and_abort(self) {
        self.cancelled.store(true, Ordering::Release);
        self.handle.abort();
    }
}

/// Bounds concurrent `RenderSnapshotFrame` tasks to at most one Before + After pair (2 permits),
/// cancelling and aborting superseded tasks whenever the target changes or >2 requests arrive.
struct SnapshotRenderLimiter {
    semaphore: Arc<Semaphore>,
    latest_generation: Arc<AtomicU64>,
    active: VecDeque<ActiveSnapshotRender>,
}

impl SnapshotRenderLimiter {
    fn new() -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_SNAPSHOT_RENDERS)),
            latest_generation: Arc::new(AtomicU64::new(0)),
            active: VecDeque::with_capacity(MAX_CONCURRENT_SNAPSHOT_RENDERS),
        }
    }

    fn prepare_slot(
        &mut self,
        scope: &SnapshotRenderScope,
        snapshot_id: &str,
    ) -> (Arc<Semaphore>, SnapshotRenderCancelGuard, Arc<AtomicBool>) {
        // Reap finished handles first.
        self.active.retain(|entry| !entry.handle.is_finished());

        // Abort any in-flight render targeting a different project/deliverable/page/tick (now
        // stale) or duplicating the exact same snapshot_id.
        let mut kept = VecDeque::with_capacity(self.active.len());
        while let Some(entry) = self.active.pop_front() {
            if &entry.scope != scope || entry.snapshot_id == snapshot_id {
                entry.cancel_and_abort();
            } else {
                kept.push_back(entry);
            }
        }
        self.active = kept;

        // Enforce hard cap of `MAX_CONCURRENT_SNAPSHOT_RENDERS` (2) tracked tasks.
        while self.active.len() >= MAX_CONCURRENT_SNAPSHOT_RENDERS {
            if let Some(evicted) = self.active.pop_front() {
                evicted.cancel_and_abort();
            }
        }

        let generation = self.latest_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let cancelled = Arc::new(AtomicBool::new(false));
        let guard = SnapshotRenderCancelGuard {
            cancelled: Arc::clone(&cancelled),
            generation,
            latest_generation: Arc::clone(&self.latest_generation),
        };
        (Arc::clone(&self.semaphore), guard, cancelled)
    }

    fn track(
        &mut self,
        scope: SnapshotRenderScope,
        snapshot_id: String,
        cancelled: Arc<AtomicBool>,
        handle: tokio::task::JoinHandle<()>,
    ) {
        self.active.push_back(ActiveSnapshotRender {
            scope,
            snapshot_id,
            cancelled,
            handle,
        });
    }

    fn abort_all(&mut self) {
        let _ = self
            .latest_generation
            .fetch_add(MAX_CONCURRENT_SNAPSHOT_RENDERS as u64, Ordering::AcqRel);
        while let Some(entry) = self.active.pop_front() {
            entry.cancel_and_abort();
        }
    }
}

/// Validates the 24-byte PNG signature and IHDR dimensions against both the reported dimensions
/// and safe preview bounds BEFORE invoking RGBA decompression so oversized PNGs cannot allocate
/// unbounded pixel buffers. Opens with `O_NOFOLLOW` on Unix to prevent symlink TOCTOU.
fn decode_validated_snapshot_png(
    safe_path: &Path,
    expected_width: u32,
    expected_height: u32,
) -> Result<(u32, u32, Vec<u8>), DaemonError> {
    let png_bytes =
        crate::chat::read_bounded_regular_file_nofollow(safe_path, 16 * 1024 * 1024).map_err(
            |err| DaemonError::MirrorApply {
                reason: format!("failed to read snapshot PNG `{}`: {err}", safe_path.display()),
            },
        )?;
    let (ihdr_width, ihdr_height) =
        crate::chat::validate_png_ihdr_bounds(&png_bytes).map_err(|err| {
            DaemonError::MirrorApply {
                reason: err.to_string(),
            }
        })?;
    if ihdr_width != expected_width || ihdr_height != expected_height {
        return Err(DaemonError::MirrorApply {
            reason: format!(
                "snapshot PNG IHDR dimensions {ihdr_width}x{ihdr_height} do not match reported {expected_width}x{expected_height}"
            ),
        });
    }
    let decoded = decode_png_bytes(&png_bytes).map_err(|err| DaemonError::MirrorApply {
        reason: err.to_string(),
    })?;
    if decoded.width != expected_width || decoded.height != expected_height {
        return Err(DaemonError::MirrorApply {
            reason: format!(
                "decoded snapshot PNG dimensions {}x{} do not match reported {}x{}",
                decoded.width, decoded.height, expected_width, expected_height
            ),
        });
    }
    Ok((decoded.width, decoded.height, decoded.pixels))
}

/// Renders and decodes a historical snapshot frame on a bounded background task (at most 2 in
/// flight for a Before + After pair) so Compare mode never blocks the `DaemonBridge` command queue
/// or WebSocket stream and drops superseded renders cleanly.
#[allow(clippy::too_many_arguments)]
fn spawn_render_snapshot_frame_task(
    limiter: &mut SnapshotRenderLimiter,
    conn: Option<DaemonConnection>,
    project_dir: Option<PathBuf>,
    snapshot_id: String,
    deliverable_id: String,
    target: SnapshotRenderTarget,
    inbox: Arc<Mutex<Vec<BridgeEvent>>>,
    waker: SharedWaker,
    reply: ReplyTo,
) {
    let scope = SnapshotRenderScope {
        project_dir: project_dir.clone(),
        deliverable_id: deliverable_id.clone(),
        target,
    };
    let (semaphore, cancel_guard, cancelled) = limiter.prepare_slot(&scope, &snapshot_id);
    let snapshot_id_key = snapshot_id.clone();
    let handle = tokio::spawn(async move {
        let Ok(_permit) = semaphore.acquire_owned().await else {
            return;
        };
        if cancel_guard.is_cancelled() {
            return;
        }
        let ev = run_render_snapshot_frame_task(
            conn.as_ref(),
            project_dir,
            snapshot_id,
            deliverable_id,
            target,
            Some(cancel_guard.clone()),
        )
        .await;
        if cancel_guard.is_cancelled() {
            return;
        }
        reply.deliver(&inbox, &waker, ev);
    });
    limiter.track(scope, snapshot_id_key, cancelled, handle);
}

async fn run_render_snapshot_frame_task(
    conn: Option<&DaemonConnection>,
    project_dir: Option<PathBuf>,
    snapshot_id: String,
    deliverable_id: String,
    target: SnapshotRenderTarget,
    cancel: Option<SnapshotRenderCancelGuard>,
) -> BridgeEvent {
    let Some(c) = conn else {
        return BridgeEvent::SnapshotFrameRenderFailed {
            project_dir: project_dir.unwrap_or_default(),
            snapshot_id,
            deliverable_id,
            target,
            reason: "zondad is not connected".to_string(),
        };
    };
    let Some(project_dir) = project_dir else {
        return BridgeEvent::SnapshotFrameRenderFailed {
            project_dir: PathBuf::new(),
            snapshot_id,
            deliverable_id,
            target,
            reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
        };
    };
    match c
        .render_snapshot_frame_rgba_checked(
            &project_dir,
            &deliverable_id,
            target,
            &snapshot_id,
            cancel,
        )
        .await
    {
        Ok((width, height, rgba)) => BridgeEvent::SnapshotFrameRendered {
            project_dir,
            snapshot_id,
            deliverable_id,
            target,
            width,
            height,
            rgba,
        },
        Err(err) => BridgeEvent::SnapshotFrameRenderFailed {
            project_dir,
            snapshot_id,
            deliverable_id,
            target,
            reason: err.to_string(),
        },
    }
}

/// Checks or installs an agent on its own task and reports the result as an event. The daemon
/// launches the agent and waits for its handshake before answering, and an install downloads
/// it first, so this must not hold up the command queue or the WebSocket stream.
fn spawn_chat_agent_task(
    conn: Option<DaemonConnection>,
    project_dir: Option<PathBuf>,
    profile: ChatAgentProfile,
    task: ChatAgentTask,
    inbox: Arc<Mutex<Vec<BridgeEvent>>>,
    waker: SharedWaker,
    reply: ReplyTo,
) {
    tokio::spawn(async move {
        let ev = run_chat_agent_task(conn.as_ref(), project_dir.as_deref(), profile, task).await;
        reply.deliver(&inbox, &waker, ev);
    });
}

/// Asks the daemon to check or install `profile`. Every outcome, including a daemon that
/// cannot be asked, is a status: the chat pane shows it beside the agent choice.
async fn run_chat_agent_task(
    conn: Option<&DaemonConnection>,
    project_dir: Option<&Path>,
    profile: ChatAgentProfile,
    task: ChatAgentTask,
) -> BridgeEvent {
    let unreachable = |reason: String| match task {
        ChatAgentTask::Check => (ChatAgentStatus::Failed { reason }, None, None),
        ChatAgentTask::Install => (ChatAgentStatus::InstallFailed { reason }, None, None),
    };
    let (status, session_config, prompt_capabilities) = match (conn, project_dir) {
        (Some(c), Some(dir)) => {
            let answer = match task {
                ChatAgentTask::Check => c.chat_agent_status_with_config(dir, profile).await,
                ChatAgentTask::Install => c.chat_agent_install_with_config(dir, profile).await,
            };
            answer.unwrap_or_else(|err| unreachable(err.to_string()))
        }
        (None, _) => unreachable("zondad is not connected".to_string()),
        (_, None) => unreachable("no active project".to_string()),
    };
    BridgeEvent::ChatAgentStatusChecked {
        profile,
        status,
        session_config,
        prompt_capabilities,
    }
}

/// Ensures `thread_id` exists on disk before a configuration update references it, creating the
/// thread (and its live session runtime) when needed so `POST /v1/chats/config` never fails
/// with thread-not-found for a fresh composer thread.
async fn ensure_chat_thread(
    conn: &DaemonConnection,
    project_dir: &Path,
    profile: ChatAgentProfile,
    thread_id: &str,
) -> Result<(), DaemonError> {
    match conn.get_chat(project_dir, thread_id).await {
        Ok(_) => Ok(()),
        Err(DaemonError::HttpStatus { status: 404, .. }) => {
            match conn
                .start_chat(project_dir, profile, Some(thread_id), None)
                .await
            {
                Ok(_) => Ok(()),
                Err(DaemonError::HttpStatus { status: 409, .. }) => Ok(()),
                Err(err) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

fn push_event(inbox: &Arc<Mutex<Vec<BridgeEvent>>>, waker: &SharedWaker, ev: BridgeEvent) {
    if let Ok(mut guard) = inbox.lock() {
        guard.push(ev);
    }
    if let Ok(guard) = waker.lock()
        && let Some(cb) = guard.as_ref()
    {
        cb();
    }
}

async fn connect_loopback_stream(port: u16) -> Result<(TcpStream, String), DaemonError> {
    match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(stream) => Ok((stream, format!("127.0.0.1:{port}"))),
        Err(v4_err) => match TcpStream::connect(("::1", port)).await {
            Ok(stream) => Ok((stream, format!("[::1]:{port}"))),
            Err(_) => Err(DaemonError::Transport {
                reason: format!("failed to connect to loopback zondad: {v4_err}"),
            }),
        },
    }
}

async fn try_connect_healthy(runtime_dir: &Path) -> Option<DaemonConnection> {
    let record = DiscoveryRecord::read_from_dir(runtime_dir).ok()?;
    let conn = DaemonConnection::from_discovery(record);
    let health = conn.health().await.ok()?;
    if health.status == "ok" && health.protocol_version == DAEMON_PROTOCOL_VERSION {
        Some(conn)
    } else {
        None
    }
}

fn spawn_detached_zondad(paths: &DaemonPaths) -> Result<(), DaemonError> {
    let bin = find_zondad_binary(paths.daemon_bin_override.as_deref())?;
    let mut cmd = Command::new(&bin);
    cmd.arg("--runtime-dir")
        .arg(&paths.runtime_dir)
        .arg("--config-dir")
        .arg(&paths.config_dir)
        .arg("--projects-dir")
        .arg(&paths.projects_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    let _child = cmd
        .spawn()
        .map_err(|source| DaemonError::Io { path: bin, source })?;
    Ok(())
}

fn find_zondad_binary(explicit_override: Option<&Path>) -> Result<PathBuf, DaemonError> {
    let exe_name = if cfg!(windows) {
        "zondad.exe"
    } else {
        "zondad"
    };

    if let Some(path) = explicit_override {
        validate_no_traversal(path)?;
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(DaemonError::DaemonBinaryNotFound)
        };
    }

    if let Some(explicit) = env::var_os("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        validate_no_traversal(&path)?;
        if path.is_file() {
            return Ok(path);
        }
    }

    if let Ok(current) = env::current_exe()
        && let Some(parent) = current.parent()
    {
        let sibling = parent.join(exe_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
        if parent.file_name().and_then(|n| n.to_str()) == Some("deps")
            && let Some(profile_dir) = parent.parent()
        {
            let target_sibling = profile_dir.join(exe_name);
            if target_sibling.is_file() {
                return Ok(target_sibling);
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(DaemonError::DaemonBinaryNotFound)
}

fn resolve_runtime_dir(
    override_dir: Option<PathBuf>,
    config_dir: &Path,
) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = override_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    if let Some(env_rt) = env::var_os("ZONDA_RUNTIME_DIR")
        && !env_rt.is_empty()
    {
        let dir = PathBuf::from(env_rt);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    if let Some(xdg_rt) = env::var_os("XDG_RUNTIME_DIR")
        && !xdg_rt.is_empty()
    {
        let dir = PathBuf::from(xdg_rt).join("zonda");
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    Ok(config_dir.to_path_buf())
}

fn resolve_config_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = override_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    if let Some(env_cfg) = env::var_os("ZONDA_CONFIG_DIR")
        && !env_cfg.is_empty()
    {
        let dir = PathBuf::from(env_cfg);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        let dir = PathBuf::from(xdg).join("zonda");
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    Ok(home_dir()?.join(".config").join("zonda"))
}

fn resolve_projects_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, DaemonError> {
    if let Some(dir) = override_dir {
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    if let Some(env_proj) = env::var_os("ZONDA_PROJECTS_DIR")
        && !env_proj.is_empty()
    {
        let dir = PathBuf::from(env_proj);
        validate_no_traversal(&dir)?;
        return Ok(dir);
    }
    Ok(home_dir()?.join("ZondaProjects"))
}

fn home_dir() -> Result<PathBuf, DaemonError> {
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home));
    }
    if let Some(profile) = env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Ok(PathBuf::from(profile));
    }
    Err(DaemonError::MissingHomeDir)
}

fn percent_encode_query_value(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let is_unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(char::from(b));
        } else {
            out.push('%');
            let hi = usize::from(b >> 4);
            let lo = usize::from(b & 0x0f);
            if let (Some(&c1), Some(&c2)) = (HEX.get(hi), HEX.get(lo)) {
                out.push(char::from(c1));
                out.push(char::from(c2));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_proto::DiffKind;

    #[test]
    fn workspace_context_payload_round_trips_and_omits_absent_fields() {
        let ctx = WorkspaceContextPayload {
            active_deliverable_id: Some("deliv-timed".to_string()),
            active_composition_id: Some("comp-timed".to_string()),
            active_page_id: None,
            active_page_index: None,
            selected_layer_id: None,
            selected_track_id: Some("track-ov".to_string()),
            selected_clip_id: Some("clip-ov".to_string()),
            playhead_ticks: Some(705_600_000),
            selected_range_start_ticks: None,
            selected_range_end_ticks: None,
        };
        let json = serde_json::to_value(&ctx).expect("serialize workspace context");
        assert_eq!(json["active_deliverable_id"], "deliv-timed");
        assert_eq!(json["selected_track_id"], "track-ov");
        assert_eq!(json["selected_clip_id"], "clip-ov");
        assert_eq!(json["playhead_ticks"], 705_600_000_i64);
        assert!(json.get("active_page_id").is_none());
        assert!(json.get("active_page_index").is_none());
        assert!(json.get("selected_layer_id").is_none());
        assert!(json.get("selected_range_start_ticks").is_none());
        assert!(json.get("selected_range_end_ticks").is_none());
        let decoded: WorkspaceContextPayload =
            serde_json::from_value(json).expect("deserialize workspace context");
        assert_eq!(decoded, ctx);

        let empty: WorkspaceContextPayload =
            serde_json::from_str("{}").expect("default workspace context");
        assert_eq!(empty, WorkspaceContextPayload::default());
        assert!(
            serde_json::from_str::<WorkspaceContextPayload>(r#"{"unexpected":1}"#).is_err(),
            "unknown fields must be rejected"
        );

        let body_without = ChatPromptBody {
            project_dir: "/tmp/project".to_string(),
            thread_id: "thread-1".to_string(),
            prompt: "hello".to_string(),
            attachments: Vec::new(),
            profile: None,
            workspace_context: None,
        };
        let body_json = serde_json::to_value(&body_without).expect("serialize prompt body");
        assert!(body_json.get("workspace_context").is_none());
        assert!(body_json.get("profile").is_none());
    }

    #[test]
    fn local_tx_echo_queue_is_bounded_and_consumes_matching_ws_diff() {
        let mut queue = VecDeque::new();
        for rev in 1..=(MAX_LOCAL_TX_ECHOES as u64 + 4) {
            record_local_tx_echo(&mut queue, (PathBuf::from("/tmp/p"), rev - 1, rev));
        }
        assert_eq!(queue.len(), MAX_LOCAL_TX_ECHOES);
        // Oldest echoes (rev 1..=4) were evicted; latest echo still matches once.
        let evicted = WsEvent::Diff {
            project_dir: "/tmp/p".to_string(),
            base_revision: 0,
            revision: 1,
            diff: DocumentDiff {
                kind: DiffKind::Commit,
                label: "old".to_string(),
                base_revision: 0,
                revision: 1,
                ops: Vec::new(),
            },
        };
        assert!(!consume_local_tx_echo(&mut queue, &evicted));

        let latest_rev = MAX_LOCAL_TX_ECHOES as u64 + 4;
        let latest = WsEvent::Diff {
            project_dir: "/tmp/p".to_string(),
            base_revision: latest_rev - 1,
            revision: latest_rev,
            diff: DocumentDiff {
                kind: DiffKind::Commit,
                label: "latest".to_string(),
                base_revision: latest_rev - 1,
                revision: latest_rev,
                ops: Vec::new(),
            },
        };
        assert!(consume_local_tx_echo(&mut queue, &latest));
        assert!(!consume_local_tx_echo(&mut queue, &latest));
        assert_eq!(queue.len(), MAX_LOCAL_TX_ECHOES - 1);
    }

    #[test]
    fn apply_tx_result_reconciles_contiguous_diff_and_rejects_gaps() {
        let initial =
            Project::new("Initial Cut", "2026-12-15T00:00:00Z").expect("create empty project");
        let mut mirror = ReadOnlyMirror::from_parts(PathBuf::from("/tmp/demo"), 1, initial.clone());

        let mut reverted = initial.clone();
        reverted.title = "Reverted Cut".to_string();

        let contiguous_tx = TxResult {
            project_dir: "/tmp/demo".to_string(),
            base_revision: 1,
            revision: 2,
            diff: DocumentDiff {
                kind: DiffKind::Undo,
                label: "undo".to_string(),
                base_revision: 1,
                revision: 2,
                ops: vec![DiffOp::DocumentReplaced {
                    previous: Box::new(initial.clone()),
                    next: Box::new(reverted.clone()),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }],
            },
        };
        assert!(mirror.apply_tx_result(&contiguous_tx));
        assert_eq!(mirror.revision(), 2);
        assert_eq!(mirror.project().title, "Reverted Cut");

        // Revision gap must be rejected without mutating the mirror.
        let gap_tx = TxResult {
            project_dir: "/tmp/demo".to_string(),
            base_revision: 5,
            revision: 6,
            diff: DocumentDiff {
                kind: DiffKind::Redo,
                label: "redo".to_string(),
                base_revision: 5,
                revision: 6,
                ops: vec![DiffOp::DocumentReplaced {
                    previous: Box::new(reverted),
                    next: Box::new(initial),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }],
            },
        };
        assert!(!mirror.apply_tx_result(&gap_tx));
        assert_eq!(mirror.revision(), 2);
        assert_eq!(mirror.project().title, "Reverted Cut");
    }

    #[tokio::test]
    async fn missing_media_refreshes_after_dispatch_tx_restore_snapshot_and_reconnect_baseline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use zonda_doc::{MediaKind, MediaStorage, MissingMediaReason};

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let proj_dir = PathBuf::from("/tmp/zonda-test-missing-refresh");
        let proj_dir_str = proj_dir.to_string_lossy().into_owned();

        let base_project =
            Project::new("Refresh Media", "2026-12-16T08:00:00Z").expect("base project");
        let missing_media_record = SmartMedia {
            id: "media-missing-1".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: "/tmp/vanished/clip.mp4".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 30 * 1024 * 1024,
            width: 128,
            height: 96,
            duration: None,
        };
        let mut with_missing_project = base_project.clone();
        with_missing_project.media.insert(
            missing_media_record.id.clone(),
            missing_media_record.clone(),
        );

        let missing_diag = MissingMedia {
            media_id: missing_media_record.id.clone(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            expected_path: missing_media_record.asset_path.clone(),
            last_known_sha256: missing_media_record.sha256.clone(),
            last_known_size_bytes: missing_media_record.size_bytes,
            reason: MissingMediaReason::NotFound,
        };

        let server_missing = Arc::new(Mutex::new(vec![missing_diag.clone()]));
        let server_missing_bg = Arc::clone(&server_missing);
        let server_proj_str = proj_dir_str.clone();
        let server_base_proj = base_project.clone();
        let server_with_missing_proj = with_missing_project.clone();

        let server_task = tokio::spawn(async move {
            for _ in 0..16 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 16 * 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req_text = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_text.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");

                let current_missing = server_missing_bg
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();

                let body_json = if path.starts_with("/v1/projects/media/status") {
                    serde_json::to_string(&MediaStatusResponse {
                        project_dir: server_proj_str.clone(),
                        total_media: usize::from(!current_missing.is_empty()),
                        missing_media: current_missing,
                    })
                    .expect("serialize status")
                } else if path.starts_with("/v1/projects/snapshots/restore") {
                    if let Ok(mut g) = server_missing_bg.lock() {
                        g.clear();
                    }
                    serde_json::to_string(&TxResult {
                        project_dir: server_proj_str.clone(),
                        base_revision: 1,
                        revision: 2,
                        diff: DocumentDiff {
                            kind: DiffKind::Commit,
                            label: "restore".to_string(),
                            base_revision: 1,
                            revision: 2,
                            ops: vec![DiffOp::DocumentReplaced {
                                previous: Box::new(server_with_missing_proj.clone()),
                                next: Box::new(server_base_proj.clone()),
                                previous_copy_docs: BTreeMap::new(),
                                next_copy_docs: BTreeMap::new(),
                            }],
                        },
                    })
                    .expect("serialize restore")
                } else if path.starts_with("/v1/projects/snapshot") {
                    serde_json::to_string(&ProjectSnapshot {
                        project_dir: server_proj_str.clone(),
                        revision: 3,
                        can_undo: false,
                        can_redo: false,
                        project: server_with_missing_proj.clone(),
                        copy_docs: BTreeMap::new(),
                        missing_media: current_missing,
                    })
                    .expect("serialize snapshot")
                } else if path.starts_with("/v1/commands") {
                    serde_json::to_string(&CommandRegistryResponse {
                        schema_version: 1,
                        active_project: Some(server_proj_str.clone()),
                        commands: Vec::new(),
                        projects: Vec::new(),
                    })
                    .expect("serialize commands")
                } else {
                    "{}".to_string()
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_json.len(),
                    body_json
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let disc = DiscoveryRecord {
            pid: 1234,
            port,
            token: "a".repeat(64),
            protocol_version: DAEMON_PROTOCOL_VERSION,
        };
        let mut conn = Some(DaemonConnection::from_discovery(disc));
        let paths = DaemonPaths {
            runtime_dir: PathBuf::from("/tmp/rt"),
            config_dir: PathBuf::from("/tmp/cfg"),
            projects_dir: PathBuf::from("/tmp/projs"),
            daemon_bin_override: None,
        };
        let mut active_mirror = Some(ReadOnlyMirror::from_parts(
            proj_dir.clone(),
            0,
            base_project,
        ));
        let mut ws_stream: Option<WsEventStream> = None;
        let mut echoes: VecDeque<LocalTxEcho> = VecDeque::new();

        // 1. DispatchTx (via reconcile_local_tx_result) adding a missing PathReference refreshes missing_media.
        let tx_resp = TxResponse {
            project_dir: proj_dir_str.clone(),
            base_revision: 0,
            revision: 1,
            diff: DocumentDiff {
                kind: DiffKind::Commit,
                label: "add missing media".to_string(),
                base_revision: 0,
                revision: 1,
                ops: vec![DiffOp::SmartMediaAdded {
                    media: missing_media_record,
                }],
            },
        };
        let (ev1, _) = reconcile_local_tx_result(
            &mut conn,
            &paths,
            &mut active_mirror,
            &mut ws_stream,
            &mut echoes,
            BridgeActionErrorKind::Transaction,
            false,
            Ok(tx_resp),
        )
        .await;
        match ev1 {
            BridgeEvent::MirrorSynced { mirror, .. } => {
                assert_eq!(mirror.revision(), 1);
                assert_eq!(mirror.missing_media().len(), 1);
                assert_eq!(mirror.missing_media()[0].media_id, "media-missing-1");
            }
            other => panic!("expected MirrorSynced with refreshed missing_media, got {other:?}"),
        }

        // 2. RestoreSnapshot refreshes missing_media cleanly (clears missing_media).
        let (ev2, _) = handle_bridge_command(
            &mut conn,
            &paths,
            BridgeCommand::RestoreSnapshot {
                snapshot_id: "snap-clean".to_string(),
            },
            &mut active_mirror,
            &mut ws_stream,
            &mut echoes,
        )
        .await;
        match ev2 {
            BridgeEvent::SnapshotRestored { mirror, .. } => {
                assert_eq!(mirror.revision(), 2);
                assert!(
                    mirror.missing_media().is_empty(),
                    "RestoreSnapshot must refresh and clear missing_media"
                );
            }
            other => panic!("expected SnapshotRestored with cleared missing_media, got {other:?}"),
        }

        // 3. Re-baselining on reconnect refreshes missing_media from snapshot.
        if let Ok(mut g) = server_missing.lock() {
            *g = vec![missing_diag];
        }
        let reconnected = conn.as_ref().expect("conn");
        let fresh = ReadOnlyMirror::baseline(reconnected, &proj_dir)
            .await
            .expect("re-baseline on reconnect");
        assert_eq!(fresh.revision(), 3);
        assert_eq!(fresh.missing_media().len(), 1);
        assert_eq!(fresh.missing_media()[0].media_id, "media-missing-1");

        server_task.abort();
    }

    #[tokio::test]
    async fn fetch_transcript_docs_with_enforces_count_byte_caps_and_skips_corrupt_entries() {
        use zonda_doc::{TranscriptAsset, TranscriptWord};
        use zonda_time::Ticks;

        let make_doc = |id: &str| TranscriptDocument {
            schema_version: 1,
            id: id.to_string(),
            source_media_id: None,
            language: "en".to_string(),
            words: vec![TranscriptWord {
                index: 0,
                text: format!("word-{id}"),
                start: Ticks::ZERO,
                end: Ticks::from_millis(200).expect("200ms"),
                confidence_bps: None,
            }],
        };

        let make_asset = |doc: &TranscriptDocument, size_override: Option<u64>| {
            let rendered = doc.to_json_pretty().expect("json");
            TranscriptAsset {
                id: doc.id.clone(),
                source_media_id: None,
                language: doc.language.clone(),
                asset_path: format!("assets/transcripts/{}.json", doc.id),
                sha256: sha256_bytes(rendered.as_bytes()),
                size_bytes: size_override.unwrap_or(rendered.len() as u64),
                word_count: doc.words.len() as u32,
                duration: doc.duration(),
            }
        };

        let mut project = Project::new("BoundsDemo", "2026-12-16T00:00:00Z").expect("project");
        let d1 = make_doc("tr-01-ok");
        let d2 = make_doc("tr-02-corrupt");
        let d3 = make_doc("tr-03-ok");
        let d4 = make_doc("tr-04-over-count");
        project
            .transcripts
            .insert(d1.id.clone(), make_asset(&d1, None));
        project
            .transcripts
            .insert(d2.id.clone(), make_asset(&d2, None));
        project
            .transcripts
            .insert(d3.id.clone(), make_asset(&d3, None));
        project
            .transcripts
            .insert(d4.id.clone(), make_asset(&d4, None));

        // 1. Corrupt single transcript is skipped while healthy siblings load; count cap = 2 stops before tr-04.
        let loaded = fetch_transcript_docs_with(&project, 2, 1024 * 1024, |id| {
            let d1 = d1.clone();
            let d3 = d3.clone();
            let d4 = d4.clone();
            async move {
                match id.as_str() {
                    "tr-01-ok" => Ok(Some(d1)),
                    "tr-02-corrupt" => Err(DaemonError::HttpStatus {
                        status: 400,
                        message: "corrupt transcript json".to_string(),
                    }),
                    "tr-03-ok" => Ok(Some(d3)),
                    "tr-04-over-count" => Ok(Some(d4)),
                    _ => Ok(None),
                }
            }
        })
        .await
        .expect("corrupt single transcript must not abort baseline");
        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains_key("tr-01-ok"));
        assert!(!loaded.contains_key("tr-02-corrupt"));
        assert!(loaded.contains_key("tr-03-ok"));
        assert!(!loaded.contains_key("tr-04-over-count"));

        // 2. Cumulative byte cap skips transcripts whose size exceeds remaining budget.
        let one_doc_bytes = d1.to_json_pretty().expect("json").len();
        let byte_capped = fetch_transcript_docs_with(&project, 10, one_doc_bytes + 10, |id| {
            let d1 = d1.clone();
            let d3 = d3.clone();
            async move {
                match id.as_str() {
                    "tr-01-ok" => Ok(Some(d1)),
                    "tr-03-ok" => Ok(Some(d3)),
                    _ => Ok(None),
                }
            }
        })
        .await
        .expect("byte cap returns bounded set cleanly");
        assert_eq!(byte_capped.len(), 1);
        assert!(byte_capped.contains_key("tr-01-ok"));

        // 3. Transport errors still propagate so disconnect handling triggers cleanly.
        let transport_err = fetch_transcript_docs_with(&project, 10, 1024 * 1024, |_id| async {
            Err(DaemonError::Transport {
                reason: "daemon socket closed".to_string(),
            })
        })
        .await
        .expect_err("transport error must propagate");
        assert!(matches!(transport_err, DaemonError::Transport { .. }));
    }

    #[test]
    fn decode_validated_snapshot_png_rejects_oversized_or_mismatched_ihdr_before_decode() {
        let tmp = tempfile::TempDir::new().expect("tempdir");

        // Craft a minimal 24-byte PNG signature + IHDR claiming 8192×8192 (exceeding max pixel
        // bounds AND mismatching 64×48) with no IDAT at all: pre-decode IHDR check must reject it
        // immediately before touching the PNG decoder.
        let mut fake_8k_ihdr = Vec::new();
        fake_8k_ihdr.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_8k_ihdr.extend_from_slice(&13u32.to_be_bytes());
        fake_8k_ihdr.extend_from_slice(b"IHDR");
        fake_8k_ihdr.extend_from_slice(&8_192u32.to_be_bytes());
        fake_8k_ihdr.extend_from_slice(&8_192u32.to_be_bytes());
        fake_8k_ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let bomb_path = tmp.path().join("bomb-8192.png");
        fs::write(&bomb_path, &fake_8k_ihdr).expect("write fake 8k ihdr");

        assert!(
            decode_validated_snapshot_png(&bomb_path, 64, 48).is_err(),
            "8192x8192 PNG must be rejected by IHDR check before decode"
        );
        assert!(
            decode_validated_snapshot_png(&bomb_path, 8_192, 8_192).is_err(),
            "8192x8192 PNG exceeding max pixel bounds must be rejected even if reported dimensions match"
        );

        // A valid 2×2 PNG whose IHDR dimensions mismatch reported 4×4 must also fail via IHDR.
        let valid_2x2 = zonda_render::encode_png_bytes(
            &zonda_render::RgbaImageBuffer::new(2, 2, [10, 20, 30, 255].repeat(4))
                .expect("2x2 rgba"),
        )
        .expect("encode 2x2 png");
        let valid_path = tmp.path().join("valid-2x2.png");
        fs::write(&valid_path, &valid_2x2).expect("write 2x2 png");

        assert!(
            decode_validated_snapshot_png(&valid_path, 4, 4).is_err(),
            "mismatched IHDR dimensions must be rejected"
        );
        let (w, h, rgba) =
            decode_validated_snapshot_png(&valid_path, 2, 2).expect("matching 2x2 png must decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgba.len(), 2 * 2 * 4);
    }

    #[cfg(unix)]
    #[test]
    fn decode_validated_snapshot_png_and_resolve_preview_reject_intra_cache_symlink() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let qa_dir = tmp.path().join(".zonda").join("cache").join("qa");
        fs::create_dir_all(&qa_dir).expect("create qa dir");

        let valid_2x2 = zonda_render::encode_png_bytes(
            &zonda_render::RgbaImageBuffer::new(2, 2, [10, 20, 30, 255].repeat(4))
                .expect("2x2 rgba"),
        )
        .expect("encode 2x2 png");
        let sibling_path = qa_dir.join("real-target.png");
        fs::write(&sibling_path, &valid_2x2).expect("write sibling png");

        let symlink_path = qa_dir.join("symlink-snap.png");
        symlink(&sibling_path, &symlink_path).expect("create intra-cache symlink");

        // Direct `decode_validated_snapshot_png` must reject via `O_NOFOLLOW`.
        assert!(
            decode_validated_snapshot_png(&symlink_path, 2, 2).is_err(),
            "decode_validated_snapshot_png must reject intra-cache symlinks via O_NOFOLLOW"
        );

        // `resolve_safe_preview_path` must also reject the intra-cache symlink before canonicalizing.
        let preview_ref = crate::chat::RenderFramePreviewRef {
            relative_path: Some(".zonda/cache/qa/symlink-snap.png".to_string()),
            output_path: None,
            deliverable_id: Some("deliv-1".to_string()),
            composition_id: None,
            width: Some(2),
            height: Some(2),
            mime_type: Some("image/png".to_string()),
            sha256: None,
        };
        assert!(
            crate::chat::resolve_safe_preview_path(tmp.path(), &preview_ref).is_err(),
            "resolve_safe_preview_path must reject intra-cache symlinks"
        );
    }

    #[tokio::test]
    async fn audio_synth_client_validation_error_preserves_daemon_connection() {
        let conn = DaemonConnection::from_discovery(DiscoveryRecord {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            pid: 1,
            port: 1,
            token: "a".repeat(64),
        });
        let invalid_req = AudioSynthRequest {
            text: None,
            copy_doc_path: None,
            language: "en".to_string(),
            tool_id: None,
            voice_id: None,
            speed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        };
        let err = conn
            .audio_synth(Path::new("/tmp/zonda-proj"), &invalid_req, None)
            .await
            .expect_err("invalid AudioSynthRequest must fail client-side");
        assert!(
            matches!(err, DaemonError::MirrorApply { .. }),
            "client-side validation must return MirrorApply (not Transport), got {err:?}"
        );

        let mut conn_slot = Some(conn);
        let mut ws_slot = None;
        let (ev, transport_lost) = bridge_action_error(
            &mut conn_slot,
            &mut ws_slot,
            BridgeActionErrorKind::MediaJob,
            err,
        );
        assert!(matches!(
            ev,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::MediaJob,
                ..
            }
        ));
        assert!(
            transport_lost.is_none(),
            "client-side validation error must not signal transport loss"
        );
        assert!(
            conn_slot.is_some(),
            "client-side validation error must not tear down healthy DaemonConnection"
        );
    }

    #[tokio::test]
    async fn snapshot_render_limiter_bounds_concurrency_to_two_and_cancels_superseded_renders() {
        let mut limiter = SnapshotRenderLimiter::new();
        let scope_p0 = SnapshotRenderScope {
            project_dir: Some(PathBuf::from("/tmp/zonda-limiter-proj")),
            deliverable_id: "deliv-1".to_string(),
            target: SnapshotRenderTarget::Page { page_index: 0 },
        };
        let scope_p1 = SnapshotRenderScope {
            project_dir: Some(PathBuf::from("/tmp/zonda-limiter-proj")),
            deliverable_id: "deliv-1".to_string(),
            target: SnapshotRenderTarget::Page { page_index: 1 },
        };

        // 1. A Before + After pair for the same target shares the 2 permits without cancelling each other.
        let (sem1, guard1, cancel1) = limiter.prepare_slot(&scope_p0, "snap-000001");
        let permit1 = sem1
            .clone()
            .try_acquire_owned()
            .expect("first permit available");
        let h1 = tokio::spawn(async move {
            let _p = permit1;
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        limiter.track(scope_p0.clone(), "snap-000001".to_string(), cancel1, h1);

        let (sem2, guard2, cancel2) = limiter.prepare_slot(&scope_p0, "snap-000002");
        let permit2 = sem2
            .clone()
            .try_acquire_owned()
            .expect("second permit available for After snapshot");
        assert!(
            sem2.try_acquire_owned().is_err(),
            "semaphore must cap concurrent snapshot renders at 2"
        );
        assert!(!guard1.is_cancelled());
        assert!(!guard2.is_cancelled());
        let h2 = tokio::spawn(async move {
            let _p = permit2;
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        limiter.track(scope_p0.clone(), "snap-000002".to_string(), cancel2, h2);

        // 2. Switching target to Page 1 immediately cancels & aborts BOTH Page 0 tasks so their
        //    permits are released and neither decodes stale PNGs.
        let (sem3, guard3, cancel3) = limiter.prepare_slot(&scope_p1, "snap-000001");
        assert!(
            guard1.is_cancelled() && guard2.is_cancelled(),
            "superseded Page 0 tasks must have their cancel guards tripped"
        );
        assert!(!guard3.is_cancelled());

        let permit3 = tokio::time::timeout(Duration::from_secs(2), sem3.acquire_owned())
            .await
            .expect("aborted Page 0 tasks must release semaphore permits promptly")
            .expect("semaphore open");
        let h3 = tokio::spawn(async move {
            let _p = permit3;
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        limiter.track(scope_p1, "snap-000001".to_string(), cancel3, h3);
        limiter.abort_all();
        assert!(guard3.is_cancelled());
    }

    #[tokio::test]
    async fn finalize_audio_synth_task_skips_stale_project_fetches_and_preserves_connection() {
        let proj_a = PathBuf::from("/tmp/zonda-stale-proj-a");
        let proj_b = PathBuf::from("/tmp/zonda-active-proj-b");
        let project_b = Project::new("Active B", "en").expect("project");
        let mut active_mirror = Some(ReadOnlyMirror::from_parts_with_copy_docs(
            proj_b.clone(),
            1,
            project_b,
            BTreeMap::new(),
        ));
        // Port 1 is unreachable, so any accidental `ReadOnlyMirror::baseline` or `list_commands`
        // HTTP fetch for stale `proj_a` would fail with a transport error and clear `conn_slot`.
        let mut conn_slot = Some(DaemonConnection::from_discovery(DiscoveryRecord {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            pid: 1,
            port: 1,
            token: "a".repeat(64),
        }));
        let mut ws_slot = None;
        let mut echoes = VecDeque::new();
        let paths = DaemonPaths {
            runtime_dir: PathBuf::from("/tmp/zonda-rt"),
            config_dir: PathBuf::from("/tmp/zonda-cfg"),
            projects_dir: PathBuf::from("/tmp/zonda-projs"),
            daemon_bin_override: None,
        };
        let stale_resp = AudioSynthResponse {
            project_dir: proj_a.to_string_lossy().into_owned(),
            base_revision: 1,
            revision: 2,
            diff: zonda_proto::DocumentDiff {
                base_revision: 1,
                revision: 2,
                kind: zonda_proto::DiffKind::Commit,
                label: "audio_synth".to_string(),
                ops: Vec::new(),
            },
            result: AudioSynthResult {
                job_id: "job-1".to_string(),
                tool_id: "mock.tts".to_string(),
                asset_id: "media-1".to_string(),
                relative_path: "assets/generated/vo.wav".to_string(),
                duration_ticks: zonda_time::Ticks::from_millis(400).expect("400ms"),
                deliverable_id: None,
                composition_id: None,
                track_id: None,
                clip_id: None,
            },
        };

        let (ev_ok, lost_ok) = finalize_audio_synth_task(
            &mut conn_slot,
            &paths,
            Some(proj_a.clone()),
            Some(42),
            false,
            Ok(stale_resp),
            &mut active_mirror,
            &mut ws_slot,
            &mut echoes,
        )
        .await;
        assert!(
            ev_ok.is_none(),
            "stale async AudioSynth Ok must be skipped without fetching baseline"
        );
        assert!(lost_ok.is_none());
        assert!(
            conn_slot.is_some(),
            "stale project completion must never disrupt newly active project's DaemonConnection"
        );

        let (ev_err, lost_err) = finalize_audio_synth_task(
            &mut conn_slot,
            &paths,
            Some(proj_a.clone()),
            Some(42),
            false,
            Err(DaemonError::Transport {
                reason: "stale transport hiccup".to_string(),
            }),
            &mut active_mirror,
            &mut ws_slot,
            &mut echoes,
        )
        .await;
        assert!(matches!(
            ev_err,
            Some(BridgeEvent::AudioSynthFailed {
                project_dir,
                request_id: 42,
                ..
            }) if project_dir == proj_a
        ));
        assert!(lost_err.is_none());
        assert!(
            conn_slot.is_some(),
            "stale project error must never tear down newly active project's DaemonConnection"
        );
    }

    #[tokio::test]
    async fn a_project_opened_without_a_baseline_still_has_its_fonts_ready() {
        use zonda_doc::{MediaKind, MediaStorage, init_project_in_dir, sha256_bytes};

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (dir, mut project) =
            init_project_in_dir(&tmp.path().join("p"), "Fonts", "2026-12-22T10:00:00Z")
                .expect("init project");
        let bytes = include_bytes!("../../../tests/fixtures/fonts/zonda-fixture-block.ttf");
        std::fs::create_dir_all(dir.join("assets")).expect("assets dir");
        std::fs::write(dir.join("assets/block.ttf"), bytes).expect("write font");
        project.media.insert(
            "font-without-baseline".to_string(),
            SmartMedia {
                id: "font-without-baseline".to_string(),
                kind: MediaKind::Font,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/block.ttf".to_string(),
                sha256: sha256_bytes(bytes),
                size_bytes: bytes.len() as u64,
                width: 0,
                height: 0,
                duration: None,
            },
        );
        let info = ProjectInfo {
            project_dir: dir.to_string_lossy().into_owned(),
            title: "Fonts".to_string(),
            revision: 1,
            project,
            missing_media: Vec::new(),
        };
        // A port that was free a moment ago, so the snapshot request is refused.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let unreachable = DaemonConnection::from_discovery(DiscoveryRecord {
            pid: 1,
            port,
            token: "a".repeat(64),
            protocol_version: 1,
        });

        let mirror = baseline_or_fallback(&unreachable, info).await;
        let ready = ProjectFonts::already_loaded(mirror.project());
        assert_eq!(ready.content_hashes().count(), 1);
    }
}
