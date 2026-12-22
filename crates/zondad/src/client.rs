use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use zonda_acp::{ExternalMcpServer, RenderFrameResult};
use zonda_doc::{validate_bcp47_language_tag, validate_json_depth, validate_no_traversal};
use zonda_plugin::{SkillStateScope, validate_skill_id};
use zonda_proto::{AudioSynthRequest, DEFAULT_MAX_PROTO_JSON_DEPTH, Transaction};

use crate::commands::CommandRegistryResponse;
use crate::discovery::{DAEMON_PROTOCOL_VERSION, DiscoveryInfo};
use crate::error::DaemonError;
use crate::protocol::{
    ApplyBrandKitRequest, ApplyCaptionStyleRequest, ApplyClipTransitionRequest,
    ApplyPlatformPresetRequest, ApplyShaderFilterRequest, AudioSynthDaemonRequest,
    AudioSynthResponse, ChatAgentInstallRequest, ChatAgentStatusRequest, ChatAgentStatusResponse,
    ChatCancelResponse, ChatCloseResponse, ChatPermissionAnswerRequest,
    ChatPermissionAnswerResponse, ChatPromptRequest, ChatPromptResponse, ChatSetConfigRequest,
    ChatSetConfigResponse, ChatStartRequest, ChatThreadListResponse, ChatThreadRefRequest,
    ChatThreadResponse, ChatTurnDiffRequest, ChatTurnDiffResponse, ChatUndoTurnRequest,
    ConsolidateMediaRequest, ConsolidateMediaResponse, DeleteSecretResponse, ErrorResponse,
    EvaluateCopyGuideRequest, EvaluateCopyGuideResponse, ExportCancelResponse,
    ExportJobListResponse, ExportJobRefRequest, ExportJobResponse, ExportStartRequest,
    ExternalMcpDeleteRequest, ExternalMcpDeleteResponse, ExternalMcpListResponse,
    ExternalMcpServerResponse, ExternalMcpToggleRequest, ExternalMcpUpsertRequest, HealthResponse,
    ImportMediaRequest, ImportMediaResponse, InpaintMediaJobRequest,
    InstantiateCopyTemplateRequest, MatteSegmentJobStartRequest, MediaJobCancelResponse,
    MediaJobListResponse, MediaJobRefRequest, MediaJobResponse, MediaJobStartRequest,
    MediaStatusResponse, PluginReloadRequest, PluginsResponse, ProjectDirRequest,
    ProjectInfoResponse, ProjectNewRequest, ProjectOpenRequest, ProjectSnapshot,
    RelinkMediaRequest, RelinkMediaResponse, RenderFrameHttpRequest, SecretKeyRequest,
    SecretPresenceResponse, SecretsListResponse, SetSecretRequest, SetSecretResponse,
    ShutdownResponse, SkillToggleRequest,
    SkillToggleResponse, SkillsResponse, SnapshotCreateRequest, SnapshotCreateResponse,
    SnapshotListResponse, SnapshotRestoreRequest, TranscribeMediaRequest, TranscribeMediaResponse,
    TranscriptCutRequest, TranscriptCutResponse, TranscriptDocRequest, TranscriptDocResponse,
    TxDispatchRequest, TxResponse, VideoGenStartRequest, WsServerMessage,
};
use crate::registry::ProjectRegistry;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const AUTO_SPAWN_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// Authenticated loopback HTTP + WebSocket client for `zondad`.
#[derive(Clone)]
pub struct DaemonClient {
    discovery: DiscoveryInfo,
}

impl fmt::Debug for DaemonClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonClient")
            .field("discovery", &self.discovery)
            .finish()
    }
}

/// Authenticated WebSocket stream receiving [`WsServerMessage`] frames from `zondad`.
pub struct WsEventStream {
    inner: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl fmt::Debug for WsEventStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsEventStream").finish_non_exhaustive()
    }
}

impl WsEventStream {
    /// Reads the next decoded [`WsServerMessage`], transparently answering WebSocket Ping frames.
    pub async fn next_message(&mut self) -> Option<Result<WsServerMessage, DaemonError>> {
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
                    let parsed = serde_json::from_str::<WsServerMessage>(text.as_str())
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
                Ok(WsMessage::Pong(_)) => continue,
                Ok(WsMessage::Close(_)) => return None,
                Ok(WsMessage::Binary(_)) => {
                    return Some(Err(DaemonError::Transport {
                        reason: "unexpected binary WebSocket frame".to_string(),
                    }));
                }
                Ok(WsMessage::Frame(_)) => continue,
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

impl DaemonClient {
    pub fn from_discovery(discovery: DiscoveryInfo) -> Self {
        Self { discovery }
    }

    pub fn discovery(&self) -> &DiscoveryInfo {
        &self.discovery
    }

    /// Connects to an already-running healthy `zondad` in `runtime_dir`, or auto-spawns a detached
    /// `zondad` process and waits for it to publish a healthy `daemon.json` (ADR-0002).
    pub async fn connect_or_spawn(
        runtime_dir: &Path,
        config_dir: Option<&Path>,
        projects_dir: Option<&Path>,
    ) -> Result<Self, DaemonError> {
        validate_no_traversal(runtime_dir)?;
        if let Some(cfg) = config_dir {
            validate_no_traversal(cfg)?;
        }
        if let Some(proj) = projects_dir {
            validate_no_traversal(proj)?;
        }

        if let Some(client) = try_connect_healthy(runtime_dir).await {
            return Ok(client);
        }

        spawn_detached_daemon(runtime_dir, config_dir, projects_dir)?;

        let deadline = Instant::now() + AUTO_SPAWN_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(client) = try_connect_healthy(runtime_dir).await {
                return Ok(client);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }

        Err(DaemonError::StartupTimeout {
            runtime_dir: runtime_dir.to_path_buf(),
        })
    }

    /// Connects to the `zondad` of `runtime_dir` if one runs and answers. Never spawns one.
    ///
    /// `None` also covers a `daemon.json` that a crashed daemon left behind, even when another
    /// program that says nothing listens on its port by now.
    pub async fn connect_if_running(runtime_dir: &Path) -> Option<Self> {
        tokio::time::timeout(HEALTH_TIMEOUT, try_connect_healthy(runtime_dir))
            .await
            .ok()
            .flatten()
    }

    /// Connects to an already-running healthy `zondad` in `runtime_dir` without spawning one.
    pub async fn connect_existing(runtime_dir: &Path) -> Result<Self, DaemonError> {
        let info = DiscoveryInfo::read_from_dir(runtime_dir)?;
        let client = Self::from_discovery(info);
        let health = client.health().await?;
        if health.status != "ok" || health.protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(DaemonError::Transport {
                reason: "daemon health probe returned unexpected status or protocol_version"
                    .to_string(),
            });
        }
        Ok(client)
    }

    pub async fn health(&self) -> Result<HealthResponse, DaemonError> {
        self.request_no_body(Method::GET, "/v1/health").await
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
        let path_and_query = if params.is_empty() {
            "/v1/commands".to_string()
        } else {
            format!("/v1/commands?{}", params.join("&"))
        };
        self.request_no_body(Method::GET, &path_and_query).await
    }

    pub async fn list_projects(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<ProjectRegistry, DaemonError> {
        let path_and_query = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "/v1/projects?config_dir={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => "/v1/projects".to_string(),
        };
        self.request_no_body(Method::GET, &path_and_query).await
    }

    pub async fn new_project(
        &self,
        name: &str,
        dir: Option<&Path>,
        config_dir: Option<&Path>,
        projects_dir: Option<&Path>,
    ) -> Result<ProjectInfoResponse, DaemonError> {
        let req = ProjectNewRequest {
            name: name.to_string(),
            dir: dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
            projects_dir: projects_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/projects/new", &req)
            .await
    }

    pub async fn open_project(
        &self,
        path: &Path,
        config_dir: Option<&Path>,
    ) -> Result<ProjectInfoResponse, DaemonError> {
        let req = ProjectOpenRequest {
            path: path.to_string_lossy().into_owned(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/projects/open", &req)
            .await
    }

    pub async fn snapshot(&self, project_dir: &Path) -> Result<ProjectSnapshot, DaemonError> {
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshot", &req)
            .await
    }

    pub async fn dispatch_tx(
        &self,
        project_dir: &Path,
        transaction: Transaction,
    ) -> Result<TxResponse, DaemonError> {
        let req = TxDispatchRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            transaction,
        };
        self.request_json(Method::POST, "/v1/projects/tx", &req)
            .await
    }

    pub async fn undo(&self, project_dir: &Path) -> Result<TxResponse, DaemonError> {
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/undo", &req)
            .await
    }

    pub async fn redo(&self, project_dir: &Path) -> Result<TxResponse, DaemonError> {
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/redo", &req)
            .await
    }

    pub async fn import_media(
        &self,
        req: &ImportMediaRequest,
    ) -> Result<ImportMediaResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/projects/media/import", req)
            .await
    }

    pub async fn media_status(
        &self,
        project_dir: &Path,
    ) -> Result<MediaStatusResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/media/status", &req)
            .await
    }

    pub async fn transcript_doc(
        &self,
        project_dir: &Path,
        transcript_id: &str,
    ) -> Result<TranscriptDocResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = TranscriptDocRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            transcript_id: transcript_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/projects/transcript/doc", &req)
            .await
    }

    pub async fn relink_media(
        &self,
        req: &RelinkMediaRequest,
    ) -> Result<RelinkMediaResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/projects/media/relink", req)
            .await
    }

    pub async fn consolidate_media(
        &self,
        req: &ConsolidateMediaRequest,
    ) -> Result<ConsolidateMediaResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/projects/media/consolidate", req)
            .await
    }

    pub async fn list_time_travel_snapshots(
        &self,
        project_dir: &Path,
    ) -> Result<SnapshotListResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/list", &req)
            .await
    }

    pub async fn create_time_travel_snapshot(
        &self,
        project_dir: &Path,
        label: &str,
    ) -> Result<SnapshotCreateResponse, DaemonError> {
        self.create_snapshot(project_dir, Some(label), false).await
    }

    /// Creates an automatic snapshot, with a label of its own when `label` is `None`.
    pub async fn create_auto_snapshot(
        &self,
        project_dir: &Path,
        label: Option<&str>,
    ) -> Result<SnapshotCreateResponse, DaemonError> {
        self.create_snapshot(project_dir, label, true).await
    }

    async fn create_snapshot(
        &self,
        project_dir: &Path,
        label: Option<&str>,
        auto: bool,
    ) -> Result<SnapshotCreateResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = SnapshotCreateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            label: label.map(str::to_string),
            auto,
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/create", &req)
            .await
    }

    pub async fn restore_time_travel_snapshot(
        &self,
        project_dir: &Path,
        snapshot_id: &str,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = SnapshotRestoreRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            snapshot_id: snapshot_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/projects/snapshots/restore", &req)
            .await
    }

    pub async fn list_plugins(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<PluginsResponse, DaemonError> {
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
        let path_and_query = if params.is_empty() {
            "/v1/plugins".to_string()
        } else {
            format!("/v1/plugins?{}", params.join("&"))
        };
        self.request_no_body(Method::GET, &path_and_query).await
    }

    pub async fn reload_plugins(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<PluginsResponse, DaemonError> {
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = PluginReloadRequest {
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/reload", &req)
            .await
    }

    pub async fn list_skills(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
        active_only: bool,
        locale: Option<&str>,
    ) -> Result<SkillsResponse, DaemonError> {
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
        if active_only {
            params.push("active_only=true".to_string());
        }
        if let Some(tag) = locale {
            validate_bcp47_language_tag(tag)?;
            params.push(format!("locale={}", percent_encode_query_value(tag)));
        }
        let path_and_query = if params.is_empty() {
            "/v1/skills".to_string()
        } else {
            format!("/v1/skills?{}", params.join("&"))
        };
        self.request_no_body(Method::GET, &path_and_query).await
    }

    pub async fn reload_skills(
        &self,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<SkillsResponse, DaemonError> {
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = PluginReloadRequest {
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/skills/reload", &req)
            .await
    }

    pub async fn set_skill_enabled(
        &self,
        skill_id: &str,
        enabled: bool,
        scope: SkillStateScope,
        project_dir: Option<&Path>,
        config_dir: Option<&Path>,
    ) -> Result<SkillToggleResponse, DaemonError> {
        validate_skill_id(skill_id)?;
        if let Some(dir) = project_dir {
            validate_no_traversal(dir)?;
        }
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = SkillToggleRequest {
            skill_id: skill_id.to_string(),
            enabled,
            scope,
            project_dir: project_dir.map(|p| p.to_string_lossy().into_owned()),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/skills/toggle", &req)
            .await
    }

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
        let req = ApplyPlatformPresetRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            composition_id: composition_id.to_string(),
            preset_id: preset_id.to_string(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/presets/apply", &req)
            .await
    }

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
        let req = ApplyBrandKitRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            brand_kit_id: brand_kit_id.to_string(),
            config_dir: config_dir.map(|p| p.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/plugins/brand-kits/apply", &req)
            .await
    }

    pub async fn apply_caption_style(
        &self,
        req: &ApplyCaptionStyleRequest,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(dir) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        self.request_json(Method::POST, "/v1/plugins/caption-styles/apply", req)
            .await
    }

    pub async fn apply_shader_filter(
        &self,
        req: &ApplyShaderFilterRequest,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(dir) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        self.request_json(Method::POST, "/v1/plugins/shaders/apply-filter", req)
            .await
    }

    pub async fn apply_clip_transition(
        &self,
        req: &ApplyClipTransitionRequest,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(dir) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        self.request_json(Method::POST, "/v1/plugins/shaders/apply-transition", req)
            .await
    }

    pub async fn instantiate_copy_template(
        &self,
        req: &InstantiateCopyTemplateRequest,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(dir) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        self.request_json(Method::POST, "/v1/plugins/social-copy/instantiate", req)
            .await
    }

    pub async fn evaluate_copy_guide(
        &self,
        req: &EvaluateCopyGuideRequest,
    ) -> Result<EvaluateCopyGuideResponse, DaemonError> {
        if let Some(dir) = req.project_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        if let Some(dir) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(dir))?;
        }
        self.request_json(Method::POST, "/v1/plugins/social-copy/evaluate", req)
            .await
    }

    pub async fn transcribe_media(
        &self,
        req: &TranscribeMediaRequest,
    ) -> Result<TranscribeMediaResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/plugins/tools/transcribe", req)
            .await
    }

    pub async fn transcript_cut(
        &self,
        req: &TranscriptCutRequest,
    ) -> Result<TranscriptCutResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        self.request_json(Method::POST, "/v1/projects/transcript/cut", req)
            .await
    }

    pub async fn start_chat_thread(
        &self,
        req: &ChatStartRequest,
    ) -> Result<ChatThreadResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/start", req)
            .await
    }

    /// Lists configured External MCP Servers (all sensitive header/env values redacted).
    pub async fn list_external_mcp_servers(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpListResponse, DaemonError> {
        let path = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!(
                    "/v1/external-mcp?config_dir={}",
                    percent_encode_query_value(&dir.to_string_lossy())
                )
            }
            None => "/v1/external-mcp".to_string(),
        };
        self.request_no_body(Method::GET, &path).await
    }

    /// Registers or updates an External MCP Server in user-scoped `~/.config/zonda/external-mcp.json`.
    pub async fn upsert_external_mcp_server(
        &self,
        server: ExternalMcpServer,
        config_dir: Option<&Path>,
    ) -> Result<ExternalMcpServerResponse, DaemonError> {
        let cfg_str = match config_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                Some(dir.to_string_lossy().into_owned())
            }
            None => None,
        };
        let req = ExternalMcpUpsertRequest {
            server,
            config_dir: cfg_str,
            preserve_existing_secrets: false,
        };
        self.request_json(Method::POST, "/v1/external-mcp/upsert", &req)
            .await
    }

    /// Enables or disables a configured External MCP Server by name.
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
        let req = ExternalMcpToggleRequest {
            name: name.to_string(),
            enabled,
            config_dir: cfg_str,
        };
        self.request_json(Method::POST, "/v1/external-mcp/toggle", &req)
            .await
    }

    /// Deletes a configured External MCP Server by name.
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
        let req = ExternalMcpDeleteRequest {
            name: name.to_string(),
            config_dir: cfg_str,
        };
        self.request_json(Method::POST, "/v1/external-mcp/delete", &req)
            .await
    }

    /// Asks whether an agent can be reached (`POST /v1/chats/agent-status`). The daemon
    /// launches the agent and completes its handshake before answering.
    pub async fn chat_agent_status(
        &self,
        req: &ChatAgentStatusRequest,
    ) -> Result<ChatAgentStatusResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/agent-status", req)
            .await
    }

    /// Installs an agent into Zonda's own folder, then reports whether it can be reached
    /// (`POST /v1/chats/agent-install`). The daemon answers when npm is done, which can take
    /// minutes.
    pub async fn chat_agent_install(
        &self,
        req: &ChatAgentInstallRequest,
    ) -> Result<ChatAgentStatusResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/agent-install", req)
            .await
    }

    /// Answers a permission request an agent is waiting on (`POST /v1/chats/permission`).
    pub async fn chat_answer_permission(
        &self,
        req: &ChatPermissionAnswerRequest,
    ) -> Result<ChatPermissionAnswerResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/permission", req)
            .await
    }

    pub async fn list_chat_threads(
        &self,
        project_dir: &Path,
    ) -> Result<ChatThreadListResponse, DaemonError> {
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/chats/list", &req)
            .await
    }

    pub async fn get_chat_thread(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<ChatThreadResponse, DaemonError> {
        let req = ChatThreadRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/get", &req).await
    }

    pub async fn send_chat_prompt(
        &self,
        req: &ChatPromptRequest,
    ) -> Result<ChatPromptResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/prompt", req)
            .await
    }

    /// Updates a chat thread's ACP session config and/or fallback permission policy
    /// (`POST /v1/chats/config`).
    pub async fn set_chat_config(
        &self,
        req: &ChatSetConfigRequest,
    ) -> Result<ChatSetConfigResponse, DaemonError> {
        self.request_json(Method::POST, "/v1/chats/config", req)
            .await
    }

    pub async fn cancel_chat_turn(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<ChatCancelResponse, DaemonError> {
        let req = ChatThreadRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/cancel", &req)
            .await
    }

    pub async fn close_chat_thread(
        &self,
        project_dir: &Path,
        thread_id: &str,
    ) -> Result<ChatCloseResponse, DaemonError> {
        let req = ChatThreadRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/close", &req)
            .await
    }

    /// Renders a Deliverable Page or exact timed `Ticks` frame from either the live document or
    /// an explicit immutable `.zonda/history.db` snapshot (`POST /v1/projects/render-frame`).
    pub async fn render_frame(
        &self,
        req: &RenderFrameHttpRequest,
    ) -> Result<RenderFrameResult, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        self.request_json(Method::POST, "/v1/projects/render-frame", req)
            .await
    }

    /// Fetches the persisted [`TurnSnapshotLink`] and [`TurnDiffSummary`] for a chat turn
    /// (`POST /v1/chats/turn-diff`).
    pub async fn chat_turn_diff(
        &self,
        project_dir: &Path,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<ChatTurnDiffResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ChatTurnDiffRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/turn-diff", &req)
            .await
    }

    /// Atomically restores a project to the specified chat turn's `pre_snapshot_id`
    /// (`POST /v1/chats/undo-turn`), respecting active-turn safety guards.
    pub async fn chat_undo_turn(
        &self,
        project_dir: &Path,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<TxResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ChatUndoTurnRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/chats/undo-turn", &req)
            .await
    }

    pub async fn start_export(
        &self,
        req: &ExportStartRequest,
    ) -> Result<ExportJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(out) = req.output_name.as_deref() {
            validate_no_traversal(Path::new(out))?;
        }
        self.request_json(Method::POST, "/v1/exports/start", req)
            .await
    }

    pub async fn list_exports(
        &self,
        project_dir: &Path,
    ) -> Result<ExportJobListResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/exports/list", &req)
            .await
    }

    pub async fn get_export(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<ExportJobResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ExportJobRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/exports/get", &req)
            .await
    }

    pub async fn cancel_export(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<ExportCancelResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ExportJobRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/exports/cancel", &req)
            .await
    }

    /// Lists masked metadata for all stored user secrets (`GET /v1/secrets`).
    pub async fn list_secrets(
        &self,
        config_dir: Option<&Path>,
    ) -> Result<SecretsListResponse, DaemonError> {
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
        self.request_no_body(Method::GET, &path).await
    }

    /// Sets or updates a named user secret (`POST /v1/secrets/set`).
    pub async fn set_secret(
        &self,
        key: &str,
        value: &str,
        config_dir: Option<&Path>,
    ) -> Result<SetSecretResponse, DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = SetSecretRequest {
            key: key.to_string(),
            value: value.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/secrets/set", &req)
            .await
    }

    /// Checks whether a named user secret is present (`POST /v1/secrets/check`).
    pub async fn check_secret(
        &self,
        key: &str,
        config_dir: Option<&Path>,
    ) -> Result<SecretPresenceResponse, DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = SecretKeyRequest {
            key: key.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/secrets/check", &req)
            .await
    }

    /// Deletes a named user secret (`POST /v1/secrets/delete`).
    pub async fn delete_secret(
        &self,
        key: &str,
        config_dir: Option<&Path>,
    ) -> Result<DeleteSecretResponse, DaemonError> {
        if let Some(dir) = config_dir {
            validate_no_traversal(dir)?;
        }
        let req = SecretKeyRequest {
            key: key.to_string(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/secrets/delete", &req)
            .await
    }

    /// Starts a tracked asynchronous Media Job (`POST /v1/media-jobs/start`).
    pub async fn start_media_job(
        &self,
        req: &MediaJobStartRequest,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(cfg) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(cfg))?;
        }
        self.request_json(Method::POST, "/v1/media-jobs/start", req)
            .await
    }

    /// Starts a tracked asynchronous `matte_segment` background removal Media Job
    /// (`POST /v1/media-jobs/matte-segment`).
    pub async fn start_matte_segment_job(
        &self,
        req: &MatteSegmentJobStartRequest,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(cfg) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(cfg))?;
        }
        self.request_json(Method::POST, "/v1/media-jobs/matte-segment", req)
            .await
    }

    /// Starts a tracked asynchronous `image_gen` Media Job (`POST /v1/media-jobs/image-gen`).
    pub async fn start_image_gen_job(
        &self,
        req: &crate::protocol::ImageGenJobStartRequest,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(cfg) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(cfg))?;
        }
        req.request.validate()?;
        self.request_json(Method::POST, "/v1/media-jobs/image-gen", req)
            .await
    }

    /// Starts a tracked asynchronous AI video generation (`video_gen`) Media Job
    /// (`POST /v1/media-jobs/video-gen`).
    pub async fn start_video_gen(
        &self,
        req: &VideoGenStartRequest,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(cfg) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(cfg))?;
        }
        req.request.validate()?;
        self.request_json(Method::POST, "/v1/media-jobs/video-gen", req)
            .await
    }

    /// Starts a tracked asynchronous `inpaint_edit` Media Job (`POST /v1/media-jobs/inpaint`).
    pub async fn start_inpaint_job(
        &self,
        req: &InpaintMediaJobRequest,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(Path::new(&req.project_dir))?;
        if let Some(cfg) = req.config_dir.as_deref() {
            validate_no_traversal(Path::new(cfg))?;
        }
        self.request_json(Method::POST, "/v1/media-jobs/inpaint", req)
            .await
    }

    /// Lists all tracked Media Jobs for `project_dir` (`POST /v1/media-jobs/list`).
    pub async fn list_media_jobs(
        &self,
        project_dir: &Path,
    ) -> Result<MediaJobListResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = ProjectDirRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
        };
        self.request_json(Method::POST, "/v1/media-jobs/list", &req)
            .await
    }

    /// Fetches a single tracked Media Job (`POST /v1/media-jobs/get`).
    pub async fn get_media_job(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = MediaJobRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/media-jobs/get", &req)
            .await
    }

    /// Cancels an active Media Job (`POST /v1/media-jobs/cancel`).
    pub async fn cancel_media_job(
        &self,
        project_dir: &Path,
        job_id: &str,
    ) -> Result<MediaJobCancelResponse, DaemonError> {
        validate_no_traversal(project_dir)?;
        let req = MediaJobRefRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
        };
        self.request_json(Method::POST, "/v1/media-jobs/cancel", &req)
            .await
    }

    /// Synthesizes voiceover audio via a configured `audio_synth` Media Tool
    /// (`POST /v1/media-tools/audio-synth`), probing exact duration in `zonda-time` ticks,
    /// importing into Smart Media, and optionally placing an audio Clip onto a timed Composition.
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
        request.validate()?;
        let body = AudioSynthDaemonRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            request: request.clone(),
            config_dir: config_dir.map(|d| d.to_string_lossy().into_owned()),
        };
        self.request_json(Method::POST, "/v1/media-tools/audio-synth", &body)
            .await
    }

    pub async fn shutdown(&self) -> Result<(), DaemonError> {
        let _: ShutdownResponse = self.request_no_body(Method::POST, "/v1/shutdown").await?;
        Ok(())
    }

    /// Opens an authenticated loopback WebSocket event stream (optionally scoped to `project_dir`).
    pub async fn connect_ws(
        &self,
        project_dir: Option<&Path>,
    ) -> Result<WsEventStream, DaemonError> {
        let query = match project_dir {
            Some(dir) => {
                validate_no_traversal(dir)?;
                format!("?project={}", percent_encode_query_value(&dir.to_string_lossy()))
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
            let message = serde_json::from_slice::<ErrorResponse>(&bytes)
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

async fn try_connect_healthy(runtime_dir: &Path) -> Option<DaemonClient> {
    let info = DiscoveryInfo::read_from_dir(runtime_dir).ok()?;
    let client = DaemonClient::from_discovery(info);
    let health = client.health().await.ok()?;
    if health.status == "ok" && health.protocol_version == DAEMON_PROTOCOL_VERSION {
        Some(client)
    } else {
        None
    }
}

fn spawn_detached_daemon(
    runtime_dir: &Path,
    config_dir: Option<&Path>,
    projects_dir: Option<&Path>,
) -> Result<(), DaemonError> {
    let bin = find_zondad_binary()?;
    let mut cmd = Command::new(&bin);
    cmd.arg("--runtime-dir").arg(runtime_dir);
    if let Some(cfg) = config_dir {
        cmd.arg("--config-dir").arg(cfg);
    }
    if let Some(proj) = projects_dir {
        cmd.arg("--projects-dir").arg(proj);
    }
    cmd.stdin(Stdio::null())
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

    let _child = cmd.spawn().map_err(|source| DaemonError::Io {
        path: bin,
        source,
    })?;
    Ok(())
}

/// Locates the `zondad` executable via `ZONDA_DAEMON_BIN`, sibling to current exe, or `PATH`.
pub fn find_zondad_binary() -> Result<PathBuf, DaemonError> {
    let exe_name = if cfg!(windows) {
        "zondad.exe"
    } else {
        "zondad"
    };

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
        // Integration test binaries live in `target/<profile>/deps/`; check parent `target/<profile>/`.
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

fn percent_encode_query_value(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let is_unreserved =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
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

    #[test]
    fn percent_encodes_spaces_and_special_query_chars() {
        assert_eq!(
            percent_encode_query_value("/tmp/Launch Campaign/a+b&c=1%"),
            "%2Ftmp%2FLaunch%20Campaign%2Fa%2Bb%26c%3D1%25"
        );
    }
}
