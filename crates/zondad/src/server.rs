use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::header::CONNECTION;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast, oneshot, watch};
use zonda_acp::{
    AcpError, ActiveWorkspaceContext, AgentHost, ChatStore, ExternalMcpRegistry,
    RenderFrameRequest, RenderFrameResult, RenderedSessionContext, SessionContextLimits,
    TurnSnapshotContext, validate_thread_id,
};
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, INTERNALS_DIR_NAME, ImportedFont, MediaKind, MediaStorage,
    PROJECT_FILE_NAME, ParseLimits, Project, SmartMedia, inspect_missing_media, load_project_dir,
    load_project_dir_with_limits, read_bounded_file, read_copy_docs, resolve_smart_media_path,
    sha256_bytes, validate_asset_file_name, validate_bcp47_language_tag, validate_identifier,
    validate_label, validate_no_traversal, verify_existing_child_within_root,
};
use zonda_engine::{EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_media::{
    ImportOptions, MediaError, RelinkOptions, RelinkOutcome, consolidate_project_media,
    relink_missing_media_from_dir, relink_smart_media, smart_media_import,
};
use zonda_plugin::{
    BUILTIN_VIDEO_GEN_STARTER_TOOL_ID, GlobalSkillsState, HttpEndpointPolicy, MediaToolBackend,
    MediaToolKind, PluginError, PluginParseLimits, PluginRegistry, ProjectSkillsExt,
    SkillStateScope, build_set_project_skill_enabled_transaction, read_project_skills_ext,
    validate_skill_id, validate_video_gen_manifest,
};
use zonda_proto::{
    Command, DEFAULT_MAX_PROTO_JSON_BYTES, DiffOp, ImageGenRequest, ImageGenResult, Transaction,
    TurnDiffSummary, TurnSnapshotLink, compute_turn_diff_summary, validate_snapshot_id,
};
use zonda_render::{OffscreenGpu, RenderError, imported_font};

use crate::chat::{ChatManager, PostTurnSnapshotCallback, resolve_chat_attachments};
use crate::client::DaemonClient;
use crate::commands::{CommandRegistry, CommandRegistryResponse, SearchableProject};
use crate::context::assemble_project_session_context_with_workspace;
use crate::discovery::{
    DAEMON_PROTOCOL_VERSION, DiscoveryInfo, InstanceLock, ensure_runtime_dir_0700,
    generate_bearer_token, remove_discovery_if_owned, resolve_agents_dir, resolve_config_dir,
    resolve_projects_dir, write_discovery_atomic,
};
use crate::error::DaemonError;
use crate::export::ExportJobManager;
use crate::inpaint::{
    InpaintJobContext, PARAM_MASK_PATH, PARAM_MODE, PARAM_PROMPT, PARAM_SEED,
    probe_image_dimensions_bounded, read_checked_cache_mask, resolve_inpaint_target_metadata,
};
use crate::mcp::{DaemonAgentHost, MCP_ENDPOINT_PATH, handle_mcp};
use crate::media_job::{
    ImageGenJobOptions, MediaJobManager, resolve_image_gen_placement, resolve_matte_segment_target,
    resolve_optional_input_media, resolve_optional_reference_image, run_audio_synth_for_state,
    validate_video_gen_placement_preflight,
};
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
    ImageGenJobStartRequest, ImportMediaRequest, ImportMediaResponse, InpaintMediaJobRequest,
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
use crate::secrets::UserSecretStore;
use crate::security::{
    SecurityState, decode_bounded_json, security_middleware, validate_loopback_bind,
};
use crate::time::now_rfc3339;

const WS_BROADCAST_CAPACITY: usize = 1024;
const CONVERGE_TIMEOUT: Duration = Duration::from_secs(5);
const CONVERGE_POLL: Duration = Duration::from_millis(25);
const WATCHDOG_INTERVAL: Duration = Duration::from_millis(500);
const MAX_CACHED_PLUGIN_VIEWS: usize = 64;

/// Startup configuration for [`start_daemon`] and [`start_or_converge`].
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub bind_addr: SocketAddr,
    pub runtime_dir: PathBuf,
    pub config_dir: Option<PathBuf>,
    pub projects_dir: Option<PathBuf>,
}

/// Outcome of [`start_or_converge`]: either this process became the live singleton daemon,
/// or it converged cleanly onto an already-healthy live instance.
#[derive(Debug)]
pub enum StartOutcome {
    Started(RunningDaemon),
    Converged(DiscoveryInfo),
}

/// Handle to a running loopback `zondad` server holding its exclusive per-user instance lock.
pub struct RunningDaemon {
    discovery: DiscoveryInfo,
    addr: SocketAddr,
    canonical_runtime_dir: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    server_thread: Option<std::thread::JoinHandle<()>>,
    _instance_lock: InstanceLock,
}

impl std::fmt::Debug for RunningDaemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunningDaemon")
            .field("discovery", &self.discovery)
            .field("addr", &self.addr)
            .field("canonical_runtime_dir", &self.canonical_runtime_dir)
            .finish()
    }
}

impl RunningDaemon {
    pub fn discovery(&self) -> &DiscoveryInfo {
        &self.discovery
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Waits until shutdown is requested (via `POST /v1/shutdown`, watchdog, or signal) and cleans up.
    pub async fn wait_until_shutdown(self) -> Result<(), DaemonError> {
        let mut rx = self.shutdown_tx.subscribe();
        if !*rx.borrow() {
            let _ = rx.changed().await;
        }
        self.finish_shutdown().await
    }

    /// Requests graceful shutdown, waits for the server to stop, removes `daemon.json`, and releases the lock.
    pub async fn shutdown(self) -> Result<(), DaemonError> {
        let _ = self.shutdown_tx.send(true);
        self.finish_shutdown().await
    }

    async fn finish_shutdown(mut self) -> Result<(), DaemonError> {
        if let Some(handle) = self.server_thread.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
        remove_discovery_if_owned(
            &self.canonical_runtime_dir,
            self.discovery.pid,
            &self.discovery.token,
        );
        drop(self._instance_lock);
        Ok(())
    }

    /// Triggers shutdown from an external signal handler without consuming `self`.
    pub fn shutdown_handle(&self) -> watch::Sender<bool> {
        self.shutdown_tx.clone()
    }
}

pub(crate) struct ProjectSession {
    pub(crate) engine: ProjectEngine,
    last_doc_sha256: String,
    last_history_sha256: Option<String>,
    last_copy_docs_sha256: String,
}

impl ProjectSession {
    pub(crate) fn open(canonical_dir: &Path) -> Result<Self, DaemonError> {
        let engine = ProjectEngine::open(canonical_dir)?;
        let (last_doc_sha256, last_history_sha256, last_copy_docs_sha256) =
            compute_project_hashes(canonical_dir)?;
        Ok(Self {
            engine,
            last_doc_sha256,
            last_history_sha256,
            last_copy_docs_sha256,
        })
    }

    fn reload_if_modified_on_disk(&mut self) -> Result<bool, DaemonError> {
        let dir = self.engine.project_dir().to_path_buf();
        let (doc_hash, hist_hash, docs_hash) = compute_project_hashes(&dir)?;
        if doc_hash != self.last_doc_sha256
            || hist_hash != self.last_history_sha256
            || docs_hash != self.last_copy_docs_sha256
        {
            self.engine = ProjectEngine::open(&dir)?;
            self.last_doc_sha256 = doc_hash;
            self.last_history_sha256 = hist_hash;
            self.last_copy_docs_sha256 = docs_hash;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn refresh_hashes(&mut self) -> Result<(), DaemonError> {
        let dir = self.engine.project_dir().to_path_buf();
        let (doc_hash, hist_hash, docs_hash) = compute_project_hashes(&dir)?;
        self.last_doc_sha256 = doc_hash;
        self.last_history_sha256 = hist_hash;
        self.last_copy_docs_sha256 = docs_hash;
        Ok(())
    }
}

fn compute_project_hashes(
    canonical_dir: &Path,
) -> Result<(String, Option<String>, String), DaemonError> {
    let limits = ParseLimits::default();
    let doc_path = verify_existing_child_within_root(canonical_dir, PROJECT_FILE_NAME)?
        .ok_or_else(|| DaemonError::Io {
            path: canonical_dir.join(PROJECT_FILE_NAME),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "zonda.json not found"),
        })?;
    if !doc_path.is_file() {
        return Err(DaemonError::NotAFile { path: doc_path });
    }
    let doc_bytes = read_bounded_file(&doc_path, limits)?;
    let doc_hash = sha256_bytes(&doc_bytes);

    let hist_hash =
        if let Some(internals) = verify_existing_child_within_root(canonical_dir, INTERNALS_DIR_NAME)?
            && internals.is_dir()
            && let Some(hist_path) =
                verify_existing_child_within_root(&internals, UNDO_HISTORY_FILE_NAME)?
        {
            if !hist_path.is_file() {
                return Err(DaemonError::NotAFile { path: hist_path });
            }
            let hist_bytes = read_bounded_file(&hist_path, limits)?;
            Some(sha256_bytes(&hist_bytes))
        } else {
            None
        };

    let copy_docs = read_copy_docs(canonical_dir)?;
    let mut docs_fingerprint = String::new();
    for (rel_path, content) in &copy_docs {
        docs_fingerprint.push_str(rel_path);
        docs_fingerprint.push('\0');
        docs_fingerprint.push_str(&sha256_bytes(content.as_bytes()));
        docs_fingerprint.push('\n');
    }
    let docs_hash = sha256_bytes(docs_fingerprint.as_bytes());

    Ok((doc_hash, hist_hash, docs_hash))
}

#[derive(Default)]
struct PluginCacheState {
    generation: u64,
    entries: BTreeMap<(PathBuf, Option<PathBuf>), PluginRegistry>,
}

type PluginCache = Arc<Mutex<PluginCacheState>>;

#[derive(Clone)]
pub(crate) struct AppState {
    pid: u32,
    default_config_dir: Option<PathBuf>,
    default_projects_dir: Option<PathBuf>,
    pub(crate) sessions: Arc<Mutex<BTreeMap<PathBuf, Arc<Mutex<ProjectSession>>>>>,
    plugins: PluginCache,
    project_plugin_configs: Arc<Mutex<BTreeMap<PathBuf, PathBuf>>>,
    pub(crate) offscreen_gpu: Arc<Mutex<Option<OffscreenGpu>>>,
    skills_state_lock: Arc<Mutex<()>>,
    external_mcp_lock: Arc<Mutex<()>>,
    pub(crate) registry_lock: Arc<Mutex<()>>,
    pub(crate) security: SecurityState,
    active_ws_projects: Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>,
    pub(crate) brand_kit_write_lock: Arc<Mutex<()>>,
    pub(crate) secrets_write_lock: Arc<Mutex<()>>,
    pub(crate) http_policy: HttpEndpointPolicy,
    pub(crate) chats: Arc<ChatManager>,
    pub(crate) exports: Arc<ExportJobManager>,
    pub(crate) media_jobs: Arc<MediaJobManager>,
    command_registry: Arc<CommandRegistry>,
    pub(crate) ws_tx: broadcast::Sender<WsServerMessage>,
    shutdown_tx: watch::Sender<bool>,
}

impl AppState {
    #[cfg(test)]
    pub(crate) fn new_for_test(cfg_dir: PathBuf, proj_root: PathBuf) -> Self {
        let (ws_tx, _) = broadcast::channel(16);
        let (shutdown_tx, _) = watch::channel(false);
        let security = SecurityState::new(12345, "test-token");
        Self {
            pid: std::process::id(),
            default_config_dir: Some(cfg_dir),
            default_projects_dir: Some(proj_root),
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            plugins: Arc::new(Mutex::new(PluginCacheState {
                generation: 0,
                entries: BTreeMap::new(),
            })),
            project_plugin_configs: Arc::new(Mutex::new(BTreeMap::new())),
            offscreen_gpu: Arc::new(Mutex::new(None)),
            skills_state_lock: Arc::new(Mutex::new(())),
            external_mcp_lock: Arc::new(Mutex::new(())),
            registry_lock: Arc::new(Mutex::new(())),
            security: security.clone(),
            active_ws_projects: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            brand_kit_write_lock: Arc::new(Mutex::new(())),
            secrets_write_lock: Arc::new(Mutex::new(())),
            http_policy: HttpEndpointPolicy::default(),
            chats: Arc::new(ChatManager::with_mcp_security(security)),
            exports: Arc::new(ExportJobManager::new()),
            media_jobs: Arc::new(MediaJobManager::new()),
            command_registry: Arc::new(CommandRegistry::with_builtin_commands()),
            ws_tx,
            shutdown_tx,
        }
    }

    pub(crate) fn resolve_effective_config_dir(
        &self,
        req_override: Option<&str>,
    ) -> Result<PathBuf, DaemonError> {
        match req_override {
            Some(raw) => {
                let path = PathBuf::from(raw);
                validate_no_traversal(&path)?;
                Ok(path)
            }
            None => resolve_config_dir(self.default_config_dir.clone()),
        }
    }

    pub(crate) fn resolve_effective_projects_dir(
        &self,
        req_override: Option<&str>,
    ) -> Result<PathBuf, DaemonError> {
        match req_override {
            Some(raw) => {
                let path = PathBuf::from(raw);
                validate_no_traversal(&path)?;
                Ok(path)
            }
            None => resolve_projects_dir(self.default_projects_dir.clone()),
        }
    }

    pub(crate) async fn has_active_ws_subscriber_for_project(&self, canonical_dir: &Path) -> bool {
        let guard = self
            .active_ws_projects
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.get(canonical_dir).copied().unwrap_or(0) > 0
    }

    pub(crate) async fn invalidate_project_caches(&self, canonical_dir: &Path) {
        {
            let mut map = self.sessions.lock().await;
            let _ = map.remove(canonical_dir);
        }
        {
            let mut cache = self.plugins.lock().await;
            cache.generation = cache.generation.saturating_add(1);
            cache
                .entries
                .retain(|(_, proj), _| proj.as_deref() != Some(canonical_dir));
        }
        {
            let mut cfg_map = self.project_plugin_configs.lock().await;
            let _ = cfg_map.remove(canonical_dir);
        }
    }

    pub(crate) async fn get_or_open_session(
        &self,
        raw_project_dir: &str,
    ) -> Result<(PathBuf, Arc<Mutex<ProjectSession>>), DaemonError> {
        let input = PathBuf::from(raw_project_dir);
        validate_no_traversal(&input)?;
        let canonical = fs::canonicalize(&input).map_err(|source| DaemonError::Io {
            path: input,
            source,
        })?;

        let mut map = self.sessions.lock().await;
        if let Some(existing) = map.get(&canonical) {
            return Ok((canonical, Arc::clone(existing)));
        }

        let session = ProjectSession::open(&canonical)?;
        let handle = Arc::new(Mutex::new(session));
        map.insert(canonical.clone(), Arc::clone(&handle));
        Ok((canonical, handle))
    }

    pub(crate) fn reload_session_and_notify(
        &self,
        canonical_dir: &Path,
        session: &mut ProjectSession,
    ) -> Result<(), DaemonError> {
        if session.reload_if_modified_on_disk()? {
            let _ = self.ws_tx.send(WsServerMessage::ResyncRequired {
                project_dir: canonical_dir.to_string_lossy().into_owned(),
                latest_revision: session.engine.revision(),
            });
        }
        Ok(())
    }

    pub(crate) fn normalize_optional_project_dir(
        raw_project_dir: Option<&str>,
    ) -> Result<Option<PathBuf>, DaemonError> {
        match raw_project_dir {
            Some(raw) => {
                let path = PathBuf::from(raw);
                validate_no_traversal(&path)?;
                let canonical = fs::canonicalize(&path).map_err(|source| DaemonError::Io {
                    path,
                    source,
                })?;
                if !canonical.is_dir() {
                    return Err(DaemonError::Doc(DocError::NotADirectory {
                        path: canonical,
                    }));
                }
                Ok(Some(canonical))
            }
            None => Ok(None),
        }
    }

    fn normalize_config_cache_key(cfg_dir: &Path) -> PathBuf {
        fs::canonicalize(cfg_dir).unwrap_or_else(|_| cfg_dir.to_path_buf())
    }

    async fn discover_plugins_blocking(
        cfg_dir: PathBuf,
        project_dir: Option<PathBuf>,
        http_policy: HttpEndpointPolicy,
    ) -> Result<PluginRegistry, DaemonError> {
        tokio::task::spawn_blocking(move || {
            PluginRegistry::discover_with_policy(
                Some(&cfg_dir),
                project_dir.as_deref(),
                PluginParseLimits::default(),
                http_policy,
            )
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("plugin discovery task failed: {err}"),
        })?
        .map_err(DaemonError::Plugin)
    }

    fn insert_bounded_plugin_cache(
        cache: &mut BTreeMap<(PathBuf, Option<PathBuf>), PluginRegistry>,
        key: (PathBuf, Option<PathBuf>),
        registry: PluginRegistry,
    ) {
        if !cache.contains_key(&key)
            && cache.len() >= MAX_CACHED_PLUGIN_VIEWS
            && let Some(evict_key) = cache
                .keys()
                .find(|(_, proj)| proj.is_some())
                .or_else(|| cache.keys().next())
                .cloned()
        {
            let _ = cache.remove(&evict_key);
        }
        cache.insert(key, registry);
    }

    async fn record_project_plugin_config(&self, project_dir: Option<&Path>, cfg_dir: &Path) {
        let Some(proj) = project_dir else {
            return;
        };
        let mut map = self.project_plugin_configs.lock().await;
        if !map.contains_key(proj)
            && map.len() >= MAX_CACHED_PLUGIN_VIEWS
            && let Some(evict) = map.keys().next().cloned()
        {
            let _ = map.remove(&evict);
        }
        map.insert(proj.to_path_buf(), cfg_dir.to_path_buf());
    }

    pub(crate) async fn resolve_project_plugin_config_dir(
        &self,
        canonical_dir: &Path,
    ) -> Result<PathBuf, DaemonError> {
        {
            let map = self.project_plugin_configs.lock().await;
            if let Some(cfg) = map.get(canonical_dir) {
                return Ok(cfg.clone());
            }
        }
        self.resolve_effective_config_dir(None)
    }

    pub(crate) async fn get_or_load_plugins(
        &self,
        cfg_dir: &Path,
        project_dir: Option<&Path>,
    ) -> Result<PluginRegistry, DaemonError> {
        self.record_project_plugin_config(project_dir, cfg_dir).await;
        let cfg_key = Self::normalize_config_cache_key(cfg_dir);
        let key = (cfg_key, project_dir.map(Path::to_path_buf));

        const MAX_RELOAD_RACE_RETRIES: usize = 3;
        for attempt in 0..MAX_RELOAD_RACE_RETRIES {
            let start_gen = {
                let cache = self.plugins.lock().await;
                if let Some(existing) = cache.entries.get(&key) {
                    return Ok(existing.clone());
                }
                cache.generation
            };

            let discovered = Self::discover_plugins_blocking(
                cfg_dir.to_path_buf(),
                project_dir.map(Path::to_path_buf),
                self.http_policy,
            )
            .await?;

            let mut cache = self.plugins.lock().await;
            if let Some(existing) = cache.entries.get(&key) {
                return Ok(existing.clone());
            }
            if cache.generation != start_gen {
                // A Reload completed while we were scanning disk; never publish a stale result.
                if attempt + 1 < MAX_RELOAD_RACE_RETRIES {
                    continue;
                }
                return Ok(discovered);
            }
            Self::insert_bounded_plugin_cache(&mut cache.entries, key, discovered.clone());
            return Ok(discovered);
        }

        Self::discover_plugins_blocking(
            cfg_dir.to_path_buf(),
            project_dir.map(Path::to_path_buf),
            self.http_policy,
        )
        .await
    }

    /// Recomputes per-project skill overrides from the authoritative open session (or `zonda.json`
    /// on disk) without rescanning `.md` files so undo/redo/snapshot restore/direct `SetProjectExt`
    /// transactions and external `zonda.json` edits never leave cached skill state stale.
    pub(crate) async fn refresh_project_skill_state(
        &self,
        registry: &mut PluginRegistry,
        project_dir: Option<&Path>,
    ) {
        let Some(canonical_proj) = project_dir else {
            return;
        };

        let open_session = {
            let map = self.sessions.lock().await;
            map.get(canonical_proj).cloned()
        };

        let project_ext: Option<ProjectSkillsExt> = if let Some(session_lock) = open_session {
            let mut session = session_lock.lock().await;
            let _ = self.reload_session_and_notify(canonical_proj, &mut session);
            read_project_skills_ext(session.engine.project())
                .ok()
                .flatten()
        } else {
            let proj_path = canonical_proj.to_path_buf();
            tokio::task::spawn_blocking(move || {
                let has_project_file =
                    verify_existing_child_within_root(&proj_path, PROJECT_FILE_NAME)
                        .ok()
                        .flatten()
                        .is_some();
                if !has_project_file {
                    return None;
                }
                load_project_dir_with_limits(&proj_path, ParseLimits::default())
                    .ok()
                    .and_then(|(_dir, project)| read_project_skills_ext(&project).ok().flatten())
            })
            .await
            .ok()
            .flatten()
        };

        registry.apply_project_disable_state(project_ext.as_ref());
    }

    pub(crate) async fn reload_plugins(
        &self,
        cfg_dir: &Path,
        project_dir: Option<&Path>,
    ) -> Result<PluginRegistry, DaemonError> {
        self.record_project_plugin_config(project_dir, cfg_dir).await;
        let cfg_key = Self::normalize_config_cache_key(cfg_dir);
        let discovered = Self::discover_plugins_blocking(
            cfg_dir.to_path_buf(),
            project_dir.map(Path::to_path_buf),
            self.http_policy,
        )
        .await?;
        let mut cache = self.plugins.lock().await;
        cache.generation = cache.generation.saturating_add(1);
        match project_dir {
            Some(proj) => {
                // Invalidate global-only cached view for this config_dir so any updated global
                // plugins are also observed on subsequent global-only queries.
                let _ = cache.entries.remove(&(cfg_key.clone(), None));
                Self::insert_bounded_plugin_cache(
                    &mut cache.entries,
                    (cfg_key, Some(proj.to_path_buf())),
                    discovered.clone(),
                );
            }
            None => {
                // Global reload invalidates cached project-scoped views for this config_dir so
                // subsequent requests pick up updated global plugins alongside project overrides.
                cache
                    .entries
                    .retain(|(cached_cfg, _), _| cached_cfg != &cfg_key);
                Self::insert_bounded_plugin_cache(
                    &mut cache.entries,
                    (cfg_key, None),
                    discovered.clone(),
                );
            }
        }
        Ok(discovered)
    }

    async fn assemble_acp_session_context(
        &self,
        canonical_dir: &Path,
        session_lock: &Arc<Mutex<ProjectSession>>,
        workspace_context: Option<&ActiveWorkspaceContext>,
    ) -> Result<RenderedSessionContext, DaemonError> {
        let project = {
            let mut session = session_lock.lock().await;
            let _ = self.reload_session_and_notify(canonical_dir, &mut session);
            session.engine.project().clone()
        };

        let cfg_dir = self.resolve_project_plugin_config_dir(canonical_dir).await?;
        let mut registry = self.get_or_load_plugins(&cfg_dir, Some(canonical_dir)).await?;
        let project_ext = read_project_skills_ext(&project).ok().flatten();
        registry.apply_project_disable_state(project_ext.as_ref());

        assemble_project_session_context_with_workspace(
            &project,
            &registry,
            SessionContextLimits::default(),
            workspace_context,
        )
    }

    async fn capture_post_turn_snapshot(
        &self,
        canonical_dir: &Path,
        thread_id: &str,
        turn_id: &str,
        pre_turn_snapshot_id: Option<&str>,
    ) -> Option<(TurnSnapshotLink, TurnDiffSummary)> {
        let pre_id = pre_turn_snapshot_id?;
        if validate_snapshot_id(pre_id).is_err() {
            return None;
        }
        let raw = canonical_dir.to_string_lossy();
        let Ok((canon, session_lock)) = self.get_or_open_session(&raw).await else {
            return None;
        };
        let mut session = session_lock.lock().await;
        let _ = self.reload_session_and_notify(&canon, &mut session);
        let loaded_pre = session.engine.load_snapshot(pre_id).ok()?;
        if session.engine.revision() <= loaded_pre.metadata.revision {
            return None;
        }
        let label = format!("AI turn {thread_id} ({turn_id}): post-turn");
        let post_meta = session
            .engine
            .create_auto_snapshot(Some(&label), now_rfc3339())
            .ok()?;

        let link = TurnSnapshotLink {
            pre_snapshot_id: loaded_pre.metadata.snapshot_id,
            post_snapshot_id: post_meta.snapshot_id,
            pre_revision: loaded_pre.metadata.revision,
            post_revision: post_meta.revision,
        };
        if link.validate().is_err() {
            return None;
        }
        let summary = compute_turn_diff_summary(
            &loaded_pre.project,
            &loaded_pre.copy_docs,
            session.engine.project(),
            session.engine.copy_docs(),
        );
        Some((link, summary))
    }
}

/// Starts a loopback `zondad` instance using the strict default [`HttpEndpointPolicy::strict`],
/// failing with [`DaemonError::AlreadyRunning`] if another instance already holds the per-user
/// lock in `config.runtime_dir`.
pub async fn start_daemon(config: DaemonConfig) -> Result<RunningDaemon, DaemonError> {
    start_daemon_with_http_policy(config, HttpEndpointPolicy::strict()).await
}

/// Starts a loopback `zondad` instance with an explicit host [`HttpEndpointPolicy`] (e.g.,
/// [`HttpEndpointPolicy::allow_loopback_for_tests`] in hermetic CI tests).
pub async fn start_daemon_with_http_policy(
    config: DaemonConfig,
    http_policy: HttpEndpointPolicy,
) -> Result<RunningDaemon, DaemonError> {
    validate_loopback_bind(config.bind_addr)?;
    let canonical_runtime_dir = ensure_runtime_dir_0700(&config.runtime_dir)?;
    let instance_lock = InstanceLock::try_acquire(&canonical_runtime_dir)?;

    let token = generate_bearer_token()?;
    let pid = std::process::id();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel::<Result<SocketAddr, DaemonError>>();

    let thread_bind_addr = config.bind_addr;
    let thread_rt_dir = canonical_runtime_dir.clone();
    let thread_cfg_dir = config.config_dir;
    let thread_proj_dir = config.projects_dir;
    let thread_token = token.clone();
    let thread_shutdown_tx = shutdown_tx.clone();

    let server_thread = std::thread::Builder::new()
        .name("zondad-server".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(source) => {
                    let _ = ready_tx.send(Err(DaemonError::Io {
                        path: thread_rt_dir,
                        source,
                    }));
                    return;
                }
            };

            rt.block_on(async move {
                let listener = match TcpListener::bind(thread_bind_addr).await {
                    Ok(listener) => listener,
                    Err(source) => {
                        let _ = ready_tx.send(Err(DaemonError::Io {
                            path: thread_rt_dir,
                            source,
                        }));
                        return;
                    }
                };
                let bound_addr = match listener.local_addr() {
                    Ok(addr) => addr,
                    Err(source) => {
                        let _ = ready_tx.send(Err(DaemonError::Io {
                            path: thread_rt_dir,
                            source,
                        }));
                        return;
                    }
                };
                if let Err(err) = validate_loopback_bind(bound_addr) {
                    let _ = ready_tx.send(Err(err));
                    return;
                }

                let discovery = DiscoveryInfo {
                    pid,
                    port: bound_addr.port(),
                    token: thread_token.clone(),
                    protocol_version: DAEMON_PROTOCOL_VERSION,
                };

                let (ws_tx, _) = broadcast::channel(WS_BROADCAST_CAPACITY);
                let security = SecurityState::new(bound_addr.port(), &thread_token);

                // Discover built-in + global plugins at daemon startup (manual Reload refreshes later).
                let mut initial_plugins = BTreeMap::new();
                if let Ok(startup_cfg) = resolve_config_dir(thread_cfg_dir.clone())
                    && let Ok(registry) = PluginRegistry::discover_with_policy(
                        Some(&startup_cfg),
                        None,
                        PluginParseLimits::default(),
                        http_policy,
                    )
                {
                    let key_cfg = AppState::normalize_config_cache_key(&startup_cfg);
                    initial_plugins.insert((key_cfg, None), registry);
                }

                let mut chat_manager = ChatManager::with_mcp_security(security.clone());
                if let Ok(startup_cfg) = resolve_config_dir(thread_cfg_dir.clone()) {
                    chat_manager = chat_manager.with_config_dir(startup_cfg);
                }
                if let Ok(agents_dir) = resolve_agents_dir(thread_cfg_dir.clone()) {
                    chat_manager = chat_manager.with_agents_dir(agents_dir);
                }
                let chats = Arc::new(chat_manager);
                let chats_for_shutdown = Arc::clone(&chats);
                let exports = Arc::new(ExportJobManager::new());
                let exports_for_shutdown = Arc::clone(&exports);
                let media_jobs = Arc::new(MediaJobManager::new());
                let media_jobs_for_shutdown = Arc::clone(&media_jobs);
                let state = AppState {
                    pid,
                    default_config_dir: thread_cfg_dir,
                    default_projects_dir: thread_proj_dir,
                    sessions: Arc::new(Mutex::new(BTreeMap::new())),
                    plugins: Arc::new(Mutex::new(PluginCacheState {
                        generation: 0,
                        entries: initial_plugins,
                    })),
                    project_plugin_configs: Arc::new(Mutex::new(BTreeMap::new())),
                    offscreen_gpu: Arc::new(Mutex::new(None)),
                    skills_state_lock: Arc::new(Mutex::new(())),
                    external_mcp_lock: Arc::new(Mutex::new(())),
                    registry_lock: Arc::new(Mutex::new(())),
                    security: security.clone(),
                    active_ws_projects: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
                    brand_kit_write_lock: Arc::new(Mutex::new(())),
                    secrets_write_lock: Arc::new(Mutex::new(())),
                    http_policy,
                    chats,
                    exports,
                    media_jobs,
                    command_registry: Arc::new(CommandRegistry::with_builtin_commands()),
                    ws_tx,
                    shutdown_tx: thread_shutdown_tx.clone(),
                };

                let router = Router::new()
                    .route("/v1/health", get(handle_health))
                    .route("/v1/commands", get(handle_list_commands))
                    .route("/v1/projects", get(handle_list_projects))
                    .route("/v1/projects/new", post(handle_new_project))
                    .route("/v1/projects/open", post(handle_open_project))
                    .route(
                        "/v1/projects/snapshot",
                        get(handle_snapshot_get).post(handle_snapshot_post),
                    )
                    .route(
                        "/v1/projects/snapshots/list",
                        post(handle_list_time_travel_snapshots),
                    )
                    .route(
                        "/v1/projects/snapshots/create",
                        post(handle_create_time_travel_snapshot),
                    )
                    .route(
                        "/v1/projects/snapshots/restore",
                        post(handle_restore_time_travel_snapshot),
                    )
                    .route("/v1/projects/render-frame", post(handle_render_frame))
                    .route("/v1/projects/tx", post(handle_tx))
                    .route("/v1/projects/transcript/doc", post(handle_get_transcript_doc))
                    .route("/v1/projects/transcript/cut", post(handle_transcript_cut))
                    .route("/v1/projects/undo", post(handle_undo))
                    .route("/v1/projects/redo", post(handle_redo))
                    .route("/v1/projects/media/import", post(handle_media_import))
                    .route("/v1/projects/media/status", post(handle_media_status))
                    .route("/v1/projects/media/relink", post(handle_media_relink))
                    .route(
                        "/v1/projects/media/consolidate",
                        post(handle_media_consolidate),
                    )
                    .route("/v1/plugins", get(handle_list_plugins))
                    .route("/v1/plugins/reload", post(handle_reload_plugins))
                    .route("/v1/skills", get(handle_list_skills))
                    .route("/v1/skills/reload", post(handle_reload_skills))
                    .route("/v1/skills/toggle", post(handle_toggle_skill))
                    .route(
                        "/v1/plugins/presets/apply",
                        post(handle_apply_platform_preset),
                    )
                    .route(
                        "/v1/plugins/brand-kits/apply",
                        post(handle_apply_brand_kit),
                    )
                    .route(
                        "/v1/plugins/caption-styles/apply",
                        post(handle_apply_caption_style),
                    )
                    .route(
                        "/v1/plugins/shaders/apply-filter",
                        post(handle_apply_shader_filter),
                    )
                    .route(
                        "/v1/plugins/shaders/apply-transition",
                        post(handle_apply_clip_transition),
                    )
                    .route(
                        "/v1/plugins/social-copy/instantiate",
                        post(handle_instantiate_copy_template),
                    )
                    .route(
                        "/v1/plugins/social-copy/evaluate",
                        post(handle_evaluate_copy_guide),
                    )
                    .route(
                        "/v1/plugins/tools/transcribe",
                        post(handle_transcribe_media),
                    )
                    .route("/v1/chats/start", post(handle_chat_start))
                    .route("/v1/chats/list", post(handle_chat_list))
                    .route("/v1/chats/get", post(handle_chat_get))
                    .route("/v1/chats/prompt", post(handle_chat_prompt))
                    .route("/v1/chats/config", post(handle_chat_config))
                    .route("/v1/chats/cancel", post(handle_chat_cancel))
                    .route("/v1/chats/close", post(handle_chat_close))
                    .route("/v1/chats/agent-status", post(handle_chat_agent_status))
                    .route("/v1/chats/agent-install", post(handle_chat_agent_install))
                    .route("/v1/chats/permission", post(handle_chat_permission))
                    .route("/v1/chats/turn-diff", post(handle_chat_turn_diff))
                    .route("/v1/chats/undo-turn", post(handle_chat_undo_turn))
                    .route("/v1/external-mcp", get(handle_list_external_mcp))
                    .route("/v1/external-mcp/upsert", post(handle_upsert_external_mcp))
                    .route("/v1/external-mcp/toggle", post(handle_toggle_external_mcp))
                    .route("/v1/external-mcp/delete", post(handle_delete_external_mcp))
                    .route("/v1/exports/start", post(handle_export_start))
                    .route("/v1/exports/list", post(handle_export_list))
                    .route("/v1/exports/get", post(handle_export_get))
                    .route("/v1/exports/cancel", post(handle_export_cancel))
                    .route("/v1/secrets", get(handle_list_secrets))
                    .route("/v1/secrets/set", post(handle_set_secret))
                    .route("/v1/secrets/check", post(handle_check_secret))
                    .route("/v1/secrets/delete", post(handle_delete_secret))
                    .route("/v1/media-jobs/start", post(handle_media_job_start))
                    .route("/v1/media-jobs/image-gen", post(handle_image_gen_job_start))
                    .route(
                        "/v1/media-jobs/matte-segment",
                        post(handle_matte_segment_job_start),
                    )
                    .route("/v1/media-jobs/video-gen", post(handle_video_gen_start))
                    .route("/v1/media-jobs/inpaint", post(handle_media_job_inpaint))
                    .route("/v1/media-jobs/list", post(handle_media_job_list))
                    .route("/v1/media-jobs/get", post(handle_media_job_get))
                    .route("/v1/media-jobs/cancel", post(handle_media_job_cancel))
                    .route("/v1/media-tools/audio-synth", post(handle_audio_synth))
                    .route(MCP_ENDPOINT_PATH, post(handle_mcp))
                    .route("/v1/shutdown", post(handle_shutdown))
                    .route("/v1/ws", get(handle_ws))
                    .layer(DefaultBodyLimit::max(DEFAULT_MAX_PROTO_JSON_BYTES))
                    .layer(middleware::from_fn_with_state(
                        security,
                        security_middleware,
                    ))
                    .with_state(state);

                // Write 0600 discovery file atomically AFTER binding socket so clients can connect immediately.
                if let Err(err) = write_discovery_atomic(&thread_rt_dir, &discovery) {
                    let _ = ready_tx.send(Err(err));
                    return;
                }

                let _ = ready_tx.send(Ok(bound_addr));

                // Watchdog exits cleanly if runtime_dir / daemon.json disappears (e.g. test TempDir drop).
                let watch_rt = thread_rt_dir.clone();
                let watch_token = thread_token;
                let watch_shutdown = thread_shutdown_tx.clone();
                let watchdog_task = tokio::spawn(async move {
                    let mut watch_rx = watch_shutdown.subscribe();
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep(WATCHDOG_INTERVAL) => {
                                let still_owned = DiscoveryInfo::read_from_dir(&watch_rt)
                                    .is_ok_and(|info| info.pid == pid && info.token == watch_token);
                                if !still_owned {
                                    let _ = watch_shutdown.send(true);
                                    break;
                                }
                            }
                            _ = watch_rx.changed() => {
                                if *watch_rx.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });

                let mut shutdown_rx = shutdown_rx;
                let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                });
                let _ = server.await;
                media_jobs_for_shutdown.cancel_all();
                exports_for_shutdown.cancel_all();
                chats_for_shutdown.shutdown_all().await;
                watchdog_task.abort();
                let _ = watchdog_task.await;
            });
        })
        .map_err(|source| DaemonError::Io {
            path: canonical_runtime_dir.clone(),
            source,
        })?;

    let bound_addr = match ready_rx.await {
        Ok(Ok(addr)) => addr,
        Ok(Err(err)) => {
            let _ = server_thread.join();
            return Err(err);
        }
        Err(_) => {
            let _ = server_thread.join();
            return Err(DaemonError::Transport {
                reason: "zondad server thread exited before reporting readiness".to_string(),
            });
        }
    };

    let discovery = DiscoveryInfo {
        pid,
        port: bound_addr.port(),
        token,
        protocol_version: DAEMON_PROTOCOL_VERSION,
    };

    Ok(RunningDaemon {
        discovery,
        addr: bound_addr,
        canonical_runtime_dir,
        shutdown_tx,
        server_thread: Some(server_thread),
        _instance_lock: instance_lock,
    })
}

/// Starts `zondad`, or if another concurrent process already holds the per-user lock, waits for it
/// to pass an authenticated health probe and converges cleanly (ADR-0002).
pub async fn start_or_converge(config: DaemonConfig) -> Result<StartOutcome, DaemonError> {
    validate_loopback_bind(config.bind_addr)?;
    let deadline = Instant::now() + CONVERGE_TIMEOUT;

    loop {
        match start_daemon(config.clone()).await {
            Ok(running) => return Ok(StartOutcome::Started(running)),
            Err(DaemonError::AlreadyRunning { .. }) => {
                if let Ok(info) = DiscoveryInfo::read_from_dir(&config.runtime_dir) {
                    let client = DaemonClient::from_discovery(info.clone());
                    if let Ok(health) = client.health().await
                        && health.status == "ok"
                        && health.protocol_version == DAEMON_PROTOCOL_VERSION
                    {
                        return Ok(StartOutcome::Converged(info));
                    }
                }

                if Instant::now() >= deadline {
                    return Err(DaemonError::StartupTimeout {
                        runtime_dir: config.runtime_dir,
                    });
                }
                tokio::time::sleep(CONVERGE_POLL).await;
            }
            Err(other) => return Err(other),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListProjectsQuery {
    config_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectQuery {
    project: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WsQuery {
    project: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginsQuery {
    project: Option<String>,
    config_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillsQuery {
    project: Option<String>,
    config_dir: Option<String>,
    active_only: Option<bool>,
    locale: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandsQuery {
    project: Option<String>,
    config_dir: Option<String>,
}

async fn handle_health(State(state): State<AppState>) -> Json<HealthResponse> {
    let status = if *state.shutdown_tx.borrow() {
        "shutting_down"
    } else {
        "ok"
    };
    Json(HealthResponse {
        status: status.to_string(),
        pid: state.pid,
        protocol_version: DAEMON_PROTOCOL_VERSION,
    })
}

async fn handle_list_commands(
    State(state): State<AppState>,
    Query(query): Query<CommandsQuery>,
) -> Result<Json<CommandRegistryResponse>, ApiError> {
    let cfg_dir = state.resolve_effective_config_dir(query.config_dir.as_deref())?;
    let project_registry = ProjectRegistry::load(&cfg_dir)?;

    let (active_project_path, active_project, has_composition, can_undo, can_redo) =
        match query.project.as_deref() {
            Some(raw) => {
                let (canonical_dir, session_lock) = state.get_or_open_session(raw).await?;
                let mut session = session_lock.lock().await;
                state.reload_session_and_notify(&canonical_dir, &mut session)?;
                let has_composition = !session.engine.project().compositions.is_empty();
                let can_undo = session.engine.can_undo();
                let can_redo = session.engine.can_redo();
                drop(session);
                let active_str = canonical_dir.to_string_lossy().into_owned();
                (
                    Some(canonical_dir),
                    Some(active_str),
                    has_composition,
                    can_undo,
                    can_redo,
                )
            }
            None => (None, None, false, false, false),
        };

    let plugin_registry = state
        .get_or_load_plugins(&cfg_dir, active_project_path.as_deref())
        .await?;

    let projects = project_registry
        .projects
        .into_iter()
        .map(|entry| {
            let is_active = active_project.as_deref() == Some(entry.path.as_str());
            SearchableProject {
                path: entry.path,
                title: entry.title,
                last_opened: entry.last_opened,
                is_active,
            }
        })
        .collect();

    Ok(Json(state.command_registry.snapshot_with_plugins(
        active_project,
        has_composition,
        can_undo,
        can_redo,
        projects,
        Some(&plugin_registry),
    )))
}

async fn handle_list_projects(
    State(state): State<AppState>,
    Query(query): Query<ListProjectsQuery>,
) -> Result<Json<ProjectRegistry>, ApiError> {
    let registry =
        crate::mcp_projects::list_projects_registry(&state, query.config_dir.as_deref()).await?;
    Ok(Json(registry))
}

async fn handle_new_project(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ProjectInfoResponse>, ApiError> {
    let req: ProjectNewRequest = read_bounded_body_json(body).await?;
    let info = crate::mcp_projects::create_project_in_state(
        &state,
        &req.name,
        req.dir.as_deref(),
        req.config_dir.as_deref(),
        req.projects_dir.as_deref(),
        false,
    )
    .await?;
    Ok(Json(info))
}

async fn handle_open_project(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ProjectInfoResponse>, ApiError> {
    let req: ProjectOpenRequest = read_bounded_body_json(body).await?;
    let info = crate::mcp_projects::open_project_in_state(
        &state,
        &req.path,
        req.config_dir.as_deref(),
        false,
    )
    .await?;
    Ok(Json(info))
}

async fn handle_snapshot_get(
    State(state): State<AppState>,
    Query(query): Query<ProjectQuery>,
) -> Result<Json<ProjectSnapshot>, ApiError> {
    build_snapshot(&state, &query.project).await
}

async fn handle_snapshot_post(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ProjectSnapshot>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    build_snapshot(&state, &req.project_dir).await
}

async fn build_snapshot(
    state: &AppState,
    raw_project_dir: &str,
) -> Result<Json<ProjectSnapshot>, ApiError> {
    let (canonical_dir, session_lock) = state.get_or_open_session(raw_project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let project = session.engine.project().clone();
    let missing_media = inspect_missing_media(&canonical_dir, &project)?;

    Ok(Json(ProjectSnapshot {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        revision: session.engine.revision(),
        can_undo: session.engine.can_undo(),
        can_redo: session.engine.can_redo(),
        project,
        copy_docs: session.engine.copy_docs().clone(),
        missing_media,
    }))
}

async fn handle_get_transcript_doc(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TranscriptDocResponse>, ApiError> {
    let req: TranscriptDocRequest = read_bounded_body_json(body).await?;
    validate_identifier(&req.transcript_id, "transcript_id").map_err(EngineError::Doc)?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let transcript = session.engine.transcript_doc(&req.transcript_id).cloned();
    drop(session);

    Ok(Json(TranscriptDocResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        transcript_id: req.transcript_id,
        transcript,
    }))
}

async fn handle_list_time_travel_snapshots(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SnapshotListResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let snapshots = session.engine.list_snapshots()?;
    drop(session);

    Ok(Json(SnapshotListResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        snapshots,
    }))
}

async fn handle_create_time_travel_snapshot(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SnapshotCreateResponse>, ApiError> {
    let req: SnapshotCreateRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let snapshot = session
        .engine
        .create_named_snapshot(req.label, now_rfc3339())?;
    drop(session);

    Ok(Json(SnapshotCreateResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        snapshot,
    }))
}

async fn handle_restore_time_travel_snapshot(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: SnapshotRestoreRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.restore_snapshot(&req.snapshot_id)?;
    session.refresh_hashes()?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;

    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(TxResponse {
        project_dir: project_dir_str,
        base_revision,
        revision,
        diff,
    }))
}

async fn handle_tx(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: TxDispatchRequest = read_bounded_body_json(body).await?;
    req.transaction.validate()?;

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.commit(req.transaction, now_rfc3339())?;
    session.refresh_hashes()?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;

    // Broadcast diff to WebSocket subscribers BEFORE returning the HTTP response (ADR-0002).
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(TxResponse {
        project_dir: project_dir_str,
        base_revision,
        revision,
        diff,
    }))
}

async fn handle_transcript_cut(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TranscriptCutResponse>, ApiError> {
    let req: TranscriptCutRequest = read_bounded_body_json(body).await?;
    let label = match req.label {
        Some(explicit) => {
            validate_label(&explicit, "label")?;
            explicit
        }
        None => format!("Transcript cut ({})", req.transcript_id),
    };
    let tx = Transaction::single(
        label,
        Command::TranscriptCut {
            composition_id: req.composition_id,
            transcript_id: req.transcript_id.clone(),
            mode: req.mode,
            spans: req.spans,
            timeline_offset: req.timeline_offset,
        },
    )?;

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.commit(tx, now_rfc3339())?;
    // Post-commit hash refresh is best-effort so a transient read error never suppresses the
    // committed response or diff broadcast (and leaves the session eligible for a later reload).
    let _ = session.refresh_hashes();

    let (transcript, removed_ranges) = diff
        .ops
        .iter()
        .find_map(|op| match op {
            DiffOp::TranscriptCutApplied {
                composition_id: _,
                transcript_id: _,
                removed_ranges,
                transcript_removed_ranges: _,
                old_timeline_duration: _,
                new_timeline_duration: _,
                track_deltas: _,
                audio_track_deltas: _,
                timed_shape_transitions: _,
                old_transcript_asset: _,
                new_transcript_asset,
                removed_words: _,
                reverted: _,
            } => Some(((**new_transcript_asset).clone(), removed_ranges.clone())),
            _ => None,
        })
        .ok_or_else(|| DaemonError::Transport {
            reason: "transcript cut transaction did not emit TranscriptCutApplied diff"
                .to_string(),
        })?;
    let remaining_word_count = transcript.word_count;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;

    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(TranscriptCutResponse {
        project_dir: project_dir_str,
        transcript,
        removed_ranges,
        remaining_word_count,
        base_revision,
        revision,
        diff,
    }))
}

pub(crate) fn derive_media_id(source: &Path, existing: &BTreeMap<String, SmartMedia>) -> String {
    let raw_stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let sanitized: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('-');
    let slug: String = trimmed.chars().take(40).collect();
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() {
        "media-asset".to_string()
    } else {
        format!("media-{slug}")
    };

    if !existing.contains_key(&base) {
        return base;
    }
    let mut suffix: u32 = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

pub(crate) fn snapshot_existing_asset_files(canonical_project: &Path) -> std::collections::BTreeSet<PathBuf> {
    let mut existing = std::collections::BTreeSet::new();
    let assets_dir = canonical_project.join(ASSETS_DIR_NAME);
    if let Ok(entries) = fs::read_dir(&assets_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            existing.insert(path.clone());
            if let Ok(canon) = fs::canonicalize(&path) {
                existing.insert(canon);
            }
        }
    }
    existing
}

pub(crate) fn rollback_imported_asset_file(canonical_project: &Path, created_file: &Path) {
    let Ok((canon_proj, persisted)) = load_project_dir(canonical_project) else {
        return;
    };
    let Ok(canon_assets) = fs::canonicalize(canon_proj.join(ASSETS_DIR_NAME)) else {
        return;
    };
    let Ok(canon_created) = fs::canonicalize(created_file) else {
        return;
    };
    if !canon_created.starts_with(&canon_assets) {
        return;
    }
    let mut referenced = std::collections::BTreeSet::new();
    for media in persisted.media.values() {
        if matches!(
            media.storage,
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
        ) {
            let candidate = canon_proj.join(&media.asset_path);
            referenced.insert(candidate.clone());
            if let Ok(canon) = fs::canonicalize(&candidate) {
                referenced.insert(canon);
            }
        }
    }
    let is_referenced = referenced.contains(created_file) || referenced.contains(&canon_created);
    if !is_referenced {
        let _ = fs::remove_file(&canon_created);
    }
}

fn commit_imported_smart_media(
    canonical_project: &Path,
    engine: &mut ProjectEngine,
    imported: &SmartMedia,
    newly_created_asset: Option<&Path>,
    timestamp: String,
) -> Result<zonda_proto::DocumentDiff, DaemonError> {
    let tx = match Transaction::single(
        format!("Import smart media `{}`", imported.id),
        Command::AddSmartMedia {
            media: imported.clone(),
        },
    ) {
        Ok(tx) => tx,
        Err(err) => {
            if let Some(created) = newly_created_asset {
                rollback_imported_asset_file(canonical_project, created);
            }
            return Err(DaemonError::Proto(err));
        }
    };
    match engine.commit(tx, timestamp) {
        Ok(diff) => Ok(diff),
        Err(err) => {
            if let Some(created) = newly_created_asset {
                rollback_imported_asset_file(canonical_project, created);
            }
            Err(DaemonError::Engine(err))
        }
    }
}

/// Describes `media` when it is a font, for the caller that just imported it into `project`.
pub(crate) async fn describe_imported_font(
    canonical_dir: PathBuf,
    project: Project,
    media: &SmartMedia,
) -> Option<ImportedFont> {
    if media.kind != MediaKind::Font {
        return None;
    }
    let media = media.clone();
    tokio::task::spawn_blocking(move || imported_font(&canonical_dir, &project, &media))
        .await
        .ok()
        .flatten()
}

async fn handle_media_import(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ImportMediaResponse>, ApiError> {
    let req: ImportMediaRequest = read_bounded_body_json(body).await?;
    if req.source_path.trim().is_empty() || req.source_path.contains('\0') {
        return Err(ApiError(DaemonError::InvalidMediaRequest {
            reason: "source_path must be a non-empty valid path",
        }));
    }
    let source_path = PathBuf::from(&req.source_path);
    validate_no_traversal(&source_path)?;
    if !source_path.is_absolute() {
        return Err(ApiError(DaemonError::InvalidMediaRequest {
            reason: "source_path must be an absolute path",
        }));
    }
    if let Some(ref media_id) = req.media_id {
        validate_identifier(media_id, "media_id")?;
    }
    if let Some(ref asset_name) = req.asset_file_name {
        let _ = validate_asset_file_name(asset_name)?;
    }

    // Reject symlinks explicitly before reading or importing any image/video/audio source.
    let lstat = fs::symlink_metadata(&source_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError(DaemonError::Media(MediaError::Io {
                path: source_path.clone(),
                source: err,
            }))
        } else {
            ApiError(DaemonError::Io {
                path: source_path.clone(),
                source: err,
            })
        }
    })?;
    if lstat.file_type().is_symlink() {
        return Err(ApiError(DaemonError::Doc(DocError::PathTraversal {
            path: source_path,
        })));
    }
    if !lstat.is_file() {
        return Err(ApiError(DaemonError::InvalidMediaRequest {
            reason: "source_path must refer to a regular file",
        }));
    }

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let media_id = match req.media_id {
        Some(id) => {
            if session.engine.project().media.contains_key(&id) {
                return Err(ApiError(DaemonError::Engine(EngineError::DuplicateId {
                    kind: "smart_media",
                    id,
                })));
            }
            id
        }
        None => derive_media_id(&source_path, &session.engine.project().media),
    };

    let existing_assets_before = snapshot_existing_asset_files(&canonical_dir);
    let dir_for_import = canonical_dir.clone();
    let src_for_import = source_path.clone();
    let id_for_import = media_id.clone();
    let options = ImportOptions {
        asset_file_name: req.asset_file_name,
        is_ai_generated: req.is_ai_generated,
    };
    let imported = tokio::task::spawn_blocking(move || {
        smart_media_import(&dir_for_import, &src_for_import, &id_for_import, options)
    })
    .await
    .map_err(|err| {
        ApiError(DaemonError::Transport {
            reason: format!("media import task failed: {err}"),
        })
    })?
    .map_err(|err| ApiError(DaemonError::Media(err)))?;

    let newly_created_asset = match imported.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            let candidate = canonical_dir.join(&imported.asset_path);
            let existed = existing_assets_before.contains(&candidate)
                || fs::canonicalize(&candidate)
                    .ok()
                    .is_some_and(|canon| existing_assets_before.contains(&canon));
            if existed { None } else { Some(candidate) }
        }
        MediaStorage::PathReference => None,
    };

    let diff = commit_imported_smart_media(
        &canonical_dir,
        &mut session.engine,
        &imported,
        newly_created_asset.as_deref(),
        now_rfc3339(),
    )
    .map_err(ApiError)?;
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    let _ = session.refresh_hashes();
    let missing_media =
        inspect_missing_media(&canonical_dir, session.engine.project()).unwrap_or_default();
    let project = session.engine.project().clone();

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);
    let font = describe_imported_font(canonical_dir, project, &imported).await;

    Ok(Json(ImportMediaResponse {
        project_dir: project_dir_str,
        media: imported,
        missing_media,
        base_revision,
        revision,
        diff,
        font_usage: font.as_ref().map(|font| font.usage),
        font_replaces: font.as_ref().map_or_else(Vec::new, |font| font.replaces.clone()),
        font_family: font.map(|font| font.family_name),
    }))
}

async fn handle_media_status(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaStatusResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let project = session.engine.project();
    let total_media = project.media.len();
    let missing_media = inspect_missing_media(&canonical_dir, project)?;
    drop(session);

    Ok(Json(MediaStatusResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        total_media,
        missing_media,
    }))
}

async fn handle_media_relink(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<RelinkMediaResponse>, ApiError> {
    let req: RelinkMediaRequest = read_bounded_body_json(body).await?;
    match (&req.candidate_path, &req.search_dir) {
        (Some(_), Some(_)) => {
            return Err(ApiError(DaemonError::InvalidMediaRequest {
                reason: "specify either candidate_path or search_dir, not both",
            }));
        }
        (None, None) => {
            return Err(ApiError(DaemonError::InvalidMediaRequest {
                reason: "must specify candidate_path or search_dir",
            }));
        }
        (Some(_), None) | (None, Some(_)) => {}
    }

    if let Some(ref media_id) = req.media_id {
        validate_identifier(media_id, "media_id")?;
    }

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = RelinkOptions {
        require_checksum_match: req.require_checksum_match,
    };

    let outcomes = if let Some(raw_candidate) = req.candidate_path {
        let Some(media_id) = req.media_id else {
            return Err(ApiError(DaemonError::InvalidMediaRequest {
                reason: "media_id is required when candidate_path is provided",
            }));
        };
        let candidate_path = PathBuf::from(&raw_candidate);
        validate_no_traversal(&candidate_path)?;
        if !candidate_path.is_absolute() {
            return Err(ApiError(DaemonError::InvalidMediaRequest {
                reason: "candidate_path must be an absolute path",
            }));
        }
        let existing = session
            .engine
            .project()
            .media
            .get(&media_id)
            .cloned()
            .ok_or_else(|| {
                ApiError(DaemonError::Media(MediaError::MediaNotFound { media_id }))
            })?;
        let dir_for_probe = canonical_dir.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            relink_smart_media(&dir_for_probe, &existing, &candidate_path, options)
        })
        .await
        .map_err(|err| {
            ApiError(DaemonError::Transport {
                reason: format!("relink task failed: {err}"),
            })
        })?
        .map_err(|err| ApiError(DaemonError::Media(err)))?;
        vec![outcome]
    } else if let Some(raw_search_dir) = req.search_dir {
        let search_dir = PathBuf::from(&raw_search_dir);
        validate_no_traversal(&search_dir)?;
        if !search_dir.is_absolute() {
            return Err(ApiError(DaemonError::InvalidMediaRequest {
                reason: "search_dir must be an absolute path",
            }));
        }
        let project_snapshot = session.engine.project().clone();
        let media_id_filter = req.media_id.clone();
        let dir_for_scan = canonical_dir.clone();
        tokio::task::spawn_blocking(move || {
            relink_missing_media_from_dir(
                &dir_for_scan,
                &project_snapshot,
                &search_dir,
                media_id_filter.as_deref(),
                options,
            )
        })
        .await
        .map_err(|err| {
            ApiError(DaemonError::Transport {
                reason: format!("relink scan task failed: {err}"),
            })
        })?
        .map_err(|err| ApiError(DaemonError::Media(err)))?
    } else {
        Vec::new()
    };

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    if outcomes.is_empty() {
        let rev = session.engine.revision();
        let missing_media = inspect_missing_media(&canonical_dir, session.engine.project())?;
        drop(session);
        return Ok(Json(RelinkMediaResponse {
            project_dir: project_dir_str,
            relinked: Vec::new(),
            missing_media,
            base_revision: rev,
            revision: rev,
            diff: None,
        }));
    }

    let label = if outcomes.len() == 1
        && let Some(only) = outcomes.first()
    {
        format!("Relink missing media `{}`", only.media_id)
    } else {
        format!("Relink {} missing media assets", outcomes.len())
    };
    let commands: Vec<Command> = outcomes
        .iter()
        .map(|o| Command::UpdateSmartMedia {
            media: o.media.clone(),
        })
        .collect();
    let diff = Transaction::new(label, commands)
        .map_err(DaemonError::from)
        .and_then(|tx| Ok(session.engine.commit(tx, now_rfc3339())?))
        .inspect_err(|_| RelinkOutcome::rollback_created_files(&outcomes, &canonical_dir))?;
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    // Post-commit bookkeeping must never suppress the committed result or diff broadcast.
    let _ = session.refresh_hashes();
    let missing_media =
        inspect_missing_media(&canonical_dir, session.engine.project()).unwrap_or_default();

    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(RelinkMediaResponse {
        project_dir: project_dir_str,
        relinked: outcomes,
        missing_media,
        base_revision,
        revision,
        diff: Some(diff),
    }))
}

async fn handle_media_consolidate(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ConsolidateMediaResponse>, ApiError> {
    let req: ConsolidateMediaRequest = read_bounded_body_json(body).await?;
    for id in &req.media_ids {
        validate_identifier(id, "media_ids")?;
    }

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let project_snapshot = session.engine.project().clone();
    let dir_for_consolidate = canonical_dir.clone();
    let media_ids = req.media_ids;
    let report = tokio::task::spawn_blocking(move || {
        consolidate_project_media(&dir_for_consolidate, &project_snapshot, &media_ids)
    })
    .await
    .map_err(|err| {
        ApiError(DaemonError::Transport {
            reason: format!("consolidate task failed: {err}"),
        })
    })?
    .map_err(|err| ApiError(DaemonError::Media(err)))?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    if report.consolidated.is_empty() {
        let rev = session.engine.revision();
        drop(session);
        return Ok(Json(ConsolidateMediaResponse {
            project_dir: project_dir_str,
            consolidated: Vec::new(),
            already_local_count: report.already_local_count,
            base_revision: rev,
            revision: rev,
            diff: None,
        }));
    }

    let commands: Vec<Command> = report
        .consolidated
        .iter()
        .map(|entry| Command::UpdateSmartMedia {
            media: entry.media.clone(),
        })
        .collect();
    let tx = match Transaction::new("Consolidate media into project", commands) {
        Ok(tx) => tx,
        Err(err) => {
            report.rollback_created_files(&canonical_dir);
            return Err(ApiError(DaemonError::Proto(err)));
        }
    };
    let diff = match session.engine.commit(tx, now_rfc3339()) {
        Ok(diff) => diff,
        Err(err) => {
            report.rollback_created_files(&canonical_dir);
            return Err(ApiError(DaemonError::Engine(err)));
        }
    };
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    // Post-commit bookkeeping must never suppress the committed result or diff broadcast.
    let _ = session.refresh_hashes();
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(ConsolidateMediaResponse {
        project_dir: project_dir_str,
        consolidated: report.consolidated,
        already_local_count: report.already_local_count,
        base_revision,
        revision,
        diff: Some(diff),
    }))
}

async fn handle_undo(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.undo()?;
    session.refresh_hashes()?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;

    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(TxResponse {
        project_dir: project_dir_str,
        base_revision,
        revision,
        diff,
    }))
}

async fn handle_redo(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.redo()?;
    session.refresh_hashes()?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;

    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(TxResponse {
        project_dir: project_dir_str,
        base_revision,
        revision,
        diff,
    }))
}

async fn handle_list_plugins(
    State(state): State<AppState>,
    Query(query): Query<PluginsQuery>,
) -> Result<Json<PluginsResponse>, ApiError> {
    let response = crate::mcp_plugins::load_plugins_response(
        &state,
        query.project.as_deref().map(Path::new),
        query.config_dir.as_deref(),
        false,
    )
    .await?;
    Ok(Json(response))
}

async fn handle_reload_plugins(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<PluginsResponse>, ApiError> {
    let req: PluginReloadRequest = read_bounded_optional_body_json(body).await?;
    let response = crate::mcp_plugins::load_plugins_response(
        &state,
        req.project_dir.as_deref().map(Path::new),
        req.config_dir.as_deref(),
        true,
    )
    .await?;
    Ok(Json(response))
}

async fn handle_list_skills(
    State(state): State<AppState>,
    Query(query): Query<SkillsQuery>,
) -> Result<Json<SkillsResponse>, ApiError> {
    if let Some(locale) = query.locale.as_deref() {
        validate_bcp47_language_tag(locale)?;
    }
    let cfg_dir = state.resolve_effective_config_dir(query.config_dir.as_deref())?;
    let project_dir = AppState::normalize_optional_project_dir(query.project.as_deref())?;
    let mut registry = state
        .get_or_load_plugins(&cfg_dir, project_dir.as_deref())
        .await?;
    state
        .refresh_project_skill_state(&mut registry, project_dir.as_deref())
        .await;
    Ok(Json(SkillsResponse::from_registry(
        &registry,
        query.active_only.unwrap_or(false),
        query.locale.as_deref(),
    )))
}

async fn handle_reload_skills(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SkillsResponse>, ApiError> {
    let req: PluginReloadRequest = read_bounded_optional_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let project_dir = AppState::normalize_optional_project_dir(req.project_dir.as_deref())?;
    let mut registry = state
        .reload_plugins(&cfg_dir, project_dir.as_deref())
        .await?;
    state
        .refresh_project_skill_state(&mut registry, project_dir.as_deref())
        .await;
    Ok(Json(SkillsResponse::from_registry(&registry, false, None)))
}

async fn handle_toggle_skill(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SkillToggleResponse>, ApiError> {
    let req: SkillToggleRequest = read_bounded_body_json(body).await?;
    validate_skill_id(&req.skill_id)?;

    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let project_dir = AppState::normalize_optional_project_dir(req.project_dir.as_deref())?;

    // Ensure the target registry view is cached and the target skill exists before mutating state.
    let initial_registry = state
        .get_or_load_plugins(&cfg_dir, project_dir.as_deref())
        .await?;
    if initial_registry.skill(&req.skill_id).is_none() {
        return Err(PluginError::SkillNotFound {
            skill_id: req.skill_id,
        }
        .into());
    }

    let cfg_key = AppState::normalize_config_cache_key(&cfg_dir);
    let updated_registry = match req.scope {
        SkillStateScope::Global => {
            let _state_guard = state.skills_state_lock.lock().await;
            let cfg_clone = cfg_dir.clone();
            let skill_id = req.skill_id.clone();
            let enabled = req.enabled;
            let global_state = tokio::task::spawn_blocking(move || -> Result<GlobalSkillsState, PluginError> {
                let mut current = GlobalSkillsState::load(&cfg_clone)?;
                current.set_enabled(&skill_id, enabled)?;
                let _ = current.save(&cfg_clone)?;
                Ok(current)
            })
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("global skills state update task failed: {err}"),
            })??;

            // Update all cached views for this config_dir in-place without rescanning `.md` files.
            let mut cache = state.plugins.lock().await;
            for ((cached_cfg, _), reg) in cache.entries.iter_mut() {
                if cached_cfg == &cfg_key {
                    reg.apply_global_disable_state(&global_state);
                }
            }
            let view_key = (cfg_key, project_dir.clone());
            let mut updated = if let Some(existing) = cache.entries.get(&view_key).cloned() {
                existing
            } else {
                let mut updated = initial_registry;
                updated.apply_global_disable_state(&global_state);
                AppState::insert_bounded_plugin_cache(&mut cache.entries, view_key, updated.clone());
                updated
            };
            drop(cache);
            state
                .refresh_project_skill_state(&mut updated, project_dir.as_deref())
                .await;
            updated
        }
        SkillStateScope::Project => {
            let Some(canonical_proj) = project_dir.clone() else {
                return Err(PluginError::InvalidField {
                    field: "project_dir",
                    reason: "project skill toggle scope requires `project_dir`",
                }
                .into());
            };

            let global_disabled = {
                let _state_guard = state.skills_state_lock.lock().await;
                let cfg_clone = cfg_dir.clone();
                let skill_id = req.skill_id.clone();
                tokio::task::spawn_blocking(move || {
                    GlobalSkillsState::load(&cfg_clone)
                        .map(|s| s.is_disabled(&skill_id))
                        .unwrap_or(false)
                })
                .await
                .unwrap_or(false)
            };

            let raw_proj = canonical_proj.to_string_lossy().into_owned();
            let (canon_dir, session_lock) = state.get_or_open_session(&raw_proj).await?;
            let mut session = session_lock.lock().await;
            state.reload_session_and_notify(&canon_dir, &mut session)?;

            let tx = build_set_project_skill_enabled_transaction(
                session.engine.project(),
                &req.skill_id,
                req.enabled,
                global_disabled,
            )?;
            let diff = session.engine.commit(tx, now_rfc3339())?;
            session.refresh_hashes()?;
            let project_ext = read_project_skills_ext(session.engine.project())?;

            let project_dir_str = canon_dir.to_string_lossy().into_owned();
            let _ = state.ws_tx.send(WsServerMessage::Diff {
                project_dir: project_dir_str,
                base_revision: diff.base_revision,
                revision: diff.revision,
                diff,
            });
            drop(session);

            let view_key = (cfg_key, Some(canon_dir));
            let mut cache = state.plugins.lock().await;
            if let Some(existing) = cache.entries.get_mut(&view_key) {
                existing.apply_project_disable_state(project_ext.as_ref());
                existing.clone()
            } else {
                let mut updated = initial_registry;
                updated.apply_project_disable_state(project_ext.as_ref());
                AppState::insert_bounded_plugin_cache(&mut cache.entries, view_key, updated.clone());
                updated
            }
        }
    };

    let skill = updated_registry
        .skill(&req.skill_id)
        .cloned()
        .ok_or(PluginError::SkillNotFound {
            skill_id: req.skill_id,
        })?;
    let skills = updated_registry.skills().into_iter().cloned().collect();
    let warnings = updated_registry.warnings().to_vec();

    Ok(Json(SkillToggleResponse {
        skill,
        scope: req.scope,
        skills,
        warnings,
    }))
}

async fn handle_apply_platform_preset(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyPlatformPresetRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::apply_platform_preset_response(
        &state,
        Path::new(&req.project_dir),
        &req.composition_id,
        &req.preset_id,
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_apply_brand_kit(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyBrandKitRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::apply_brand_kit_response(
        &state,
        Path::new(&req.project_dir),
        &req.brand_kit_id,
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_apply_caption_style(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyCaptionStyleRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::apply_caption_style_response(
        &state,
        Path::new(&req.project_dir),
        &req.composition_id,
        &req.track_id,
        &req.preset_id,
        req.clip_ids.as_deref(),
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_apply_shader_filter(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyShaderFilterRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::apply_shader_filter_response(
        &state,
        Path::new(&req.project_dir),
        &req.shader_id,
        req.target,
        req.binding_id.as_deref(),
        req.params,
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_apply_clip_transition(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyClipTransitionRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::apply_clip_transition_response(
        &state,
        Path::new(&req.project_dir),
        &req.shader_id,
        &req.composition_id,
        &req.from_track_id,
        &req.from_clip_id,
        &req.to_track_id,
        &req.to_clip_id,
        req.transition_id.as_deref(),
        req.params,
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_instantiate_copy_template(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: InstantiateCopyTemplateRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::instantiate_copy_template_response(
        &state,
        Path::new(&req.project_dir),
        &req.deliverable_id,
        &req.template_id,
        req.copy_doc_id.as_deref(),
        req.title.as_deref(),
        req.path.as_deref(),
        req.language.as_deref(),
        Some(req.overwrite_existing),
        None,
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_evaluate_copy_guide(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<EvaluateCopyGuideResponse>, ApiError> {
    let req: EvaluateCopyGuideRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_plugins::evaluate_copy_guide_response(
        &state,
        req.project_dir.as_deref().map(Path::new),
        req.deliverable_id.as_deref(),
        req.copy_doc_id.as_deref(),
        req.copy_doc_path.as_deref(),
        req.content.as_deref(),
        req.platform_id.as_deref(),
        req.config_dir.as_deref(),
    )
    .await?;
    Ok(Json(response))
}

async fn handle_transcribe_media(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TranscribeMediaResponse>, ApiError> {
    let req: TranscribeMediaRequest = read_bounded_body_json(body).await?;
    let response = crate::mcp_media_export::transcribe_media_response(
        &state,
        Path::new(&req.project_dir),
        crate::mcp_media_export::TranscribeMediaOptions {
            composition_id: &req.composition_id,
            media_id: req.media_id.as_deref(),
            source_path: req.source_path.as_deref(),
            language: &req.language,
            tool_id: req.tool_id.as_deref(),
            model_path: req.model_path.as_deref(),
            transcript_id: req.transcript_id.as_deref(),
            track_id: req.track_id.as_deref(),
            track_name: req.track_name.as_deref(),
            config_dir_override: req.config_dir.as_deref(),
        },
        None,
    )
    .await?;
    Ok(Json(response))
}

pub(crate) fn generate_default_transcript_id(language: &str) -> String {
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);
    let lang_slug: String = language
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(16)
        .collect();
    if lang_slug.is_empty() {
        format!("tr-{suffix:08x}")
    } else {
        format!("tr-{lang_slug}-{suffix:08x}")
    }
}

/// Runs `work` to its end even if the client hangs up, which drops its handler: for work that
/// must not stop halfway.
async fn run_to_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, DaemonError>> + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::spawn(work).await.unwrap_or_else(|err| {
        Err(DaemonError::Transport {
            reason: format!("request handler stopped: {err}"),
        })
    })
}

async fn handle_chat_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatThreadResponse>, ApiError> {
    let req: ChatStartRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.start_thread(&canonical_dir, &req).await?;
    Ok(Json(resp))
}

async fn handle_chat_list(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatThreadListResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.list_threads(&canonical_dir).await?;
    Ok(Json(resp))
}

async fn handle_chat_get(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatThreadResponse>, ApiError> {
    let req: ChatThreadRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.get_thread(&canonical_dir, &req.thread_id).await?;
    Ok(Json(resp))
}

async fn handle_chat_prompt(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatPromptResponse>, ApiError> {
    let req: ChatPromptRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let resolved_attachments = if req.attachments.is_empty() {
        Vec::new()
    } else {
        let mut session = session_lock.lock().await;
        let _ = state.reload_session_and_notify(&canonical_dir, &mut session);
        let project = session.engine.project().clone();
        let copy_docs = session.engine.copy_docs().clone();
        drop(session);
        resolve_chat_attachments(&canonical_dir, &project, &copy_docs, &req.attachments)?
    };
    let session_context = Some(
        state
            .assemble_acp_session_context(
                &canonical_dir,
                &session_lock,
                req.workspace_context.as_ref(),
            )
            .await?,
    );
    let hook_state = state.clone();
    let post_turn_hook: PostTurnSnapshotCallback =
        Arc::new(move |proj_dir, thread_id, turn_id, pre_snap_id| {
            let st = hook_state.clone();
            Box::pin(async move {
                st.capture_post_turn_snapshot(
                    &proj_dir,
                    &thread_id,
                    &turn_id,
                    pre_snap_id.as_deref(),
                )
                .await
            })
        });
    let resp = state
        .chats
        .send_prompt_with_context_and_snapshot_hook(
            &canonical_dir,
            &req,
            state.ws_tx.clone(),
            resolved_attachments,
            session_context,
            Some(post_turn_hook),
        )
        .await?;
    Ok(Json(resp))
}

async fn handle_chat_config(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatSetConfigResponse>, ApiError> {
    let req: ChatSetConfigRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = run_to_end(async move {
        state
            .chats
            .set_config(&canonical_dir, &req, state.ws_tx.clone())
            .await
    })
    .await?;
    Ok(Json(resp))
}

async fn handle_chat_cancel(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatCancelResponse>, ApiError> {
    let req: ChatThreadRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = run_to_end(async move {
        state.chats.cancel_turn(&canonical_dir, &req.thread_id).await
    })
    .await?;
    Ok(Json(resp))
}

async fn handle_chat_close(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatCloseResponse>, ApiError> {
    let req: ChatThreadRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = run_to_end(async move {
        state.chats.close_thread(&canonical_dir, &req.thread_id).await
    })
    .await?;
    Ok(Json(resp))
}

async fn handle_chat_agent_status(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatAgentStatusResponse>, ApiError> {
    let req: ChatAgentStatusRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.agent_status(&canonical_dir, &req).await;
    Ok(Json(resp))
}

async fn handle_chat_agent_install(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatAgentStatusResponse>, ApiError> {
    let req: ChatAgentInstallRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.install_agent(&canonical_dir, &req).await;
    Ok(Json(resp))
}

async fn handle_chat_permission(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatPermissionAnswerResponse>, ApiError> {
    let req: ChatPermissionAnswerRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = run_to_end(async move {
        state.chats.answer_permission(&canonical_dir, &req).await
    })
    .await?;
    Ok(Json(resp))
}

async fn handle_render_frame(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<RenderFrameResult>, ApiError> {
    let req: RenderFrameHttpRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let host = DaemonAgentHost::new(state);
    let result = host
        .render_frame(
            &canonical_dir,
            RenderFrameRequest {
                deliverable_id: req.deliverable_id,
                target: req.target,
                show_safe_zones: req.show_safe_zones,
                snapshot_id: req.snapshot_id,
            },
        )
        .await
        .map_err(DaemonError::Acp)?;
    Ok(Json(result))
}

async fn handle_chat_turn_diff(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatTurnDiffResponse>, ApiError> {
    let req: ChatTurnDiffRequest = read_bounded_body_json(body).await?;
    let _ = validate_thread_id(&req.thread_id).map_err(DaemonError::Acp)?;
    validate_identifier(&req.turn_id, "turn_id")?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let store = ChatStore::new(&canonical_dir).map_err(DaemonError::Acp)?;
    let thread = store
        .load_thread(&req.thread_id)
        .map_err(DaemonError::Acp)?;
    let Some(turn) = thread.turns.into_iter().find(|t| t.turn_id == req.turn_id) else {
        return Err(ApiError::from(DaemonError::Acp(AcpError::HostNotFound {
            reason: format!(
                "chat turn `{}` not found in thread `{}`",
                req.turn_id, req.thread_id
            ),
        })));
    };

    if let Some(link) = turn.snapshot_link.as_ref() {
        link.validate()?;
    }

    let mut diff_summary = turn.diff_summary;
    if diff_summary.is_none()
        && let Some(link) = turn.snapshot_link.as_ref()
    {
        let session = session_lock.lock().await;
        if let (Ok(before), Ok(after)) = (
            session.engine.load_snapshot(&link.pre_snapshot_id),
            session.engine.load_snapshot(&link.post_snapshot_id),
        ) {
            diff_summary = Some(compute_turn_diff_summary(
                &before.project,
                &before.copy_docs,
                &after.project,
                &after.copy_docs,
            ));
        }
    }

    Ok(Json(ChatTurnDiffResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        thread_id: req.thread_id,
        turn_id: req.turn_id,
        snapshot_link: turn.snapshot_link,
        diff_summary,
    }))
}

async fn handle_chat_undo_turn(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ChatUndoTurnRequest = read_bounded_body_json(body).await?;
    let _ = validate_thread_id(&req.thread_id).map_err(DaemonError::Acp)?;
    validate_identifier(&req.turn_id, "turn_id")?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    if state.chats.has_active_turn_for_project(&canonical_dir).await {
        return Err(ApiError::from(DaemonError::Acp(AcpError::TurnInProgress)));
    }

    let store = ChatStore::new(&canonical_dir).map_err(DaemonError::Acp)?;
    let thread = store
        .load_thread(&req.thread_id)
        .map_err(DaemonError::Acp)?;
    let Some(turn) = thread.turns.into_iter().find(|t| t.turn_id == req.turn_id) else {
        return Err(ApiError::from(DaemonError::Acp(AcpError::HostNotFound {
            reason: format!(
                "chat turn `{}` not found in thread `{}`",
                req.turn_id, req.thread_id
            ),
        })));
    };
    let Some(link) = turn.snapshot_link else {
        return Err(ApiError::from(DaemonError::Acp(AcpError::HostRejected {
            reason: format!(
                "chat turn `{}` has no pre-turn snapshot link to undo",
                req.turn_id
            ),
        })));
    };
    link.validate()?;

    let project_gate = state.chats.project_turn_gate(&canonical_dir).await;
    let _project_gate_guard = project_gate.lock().await;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    if state.chats.has_active_turn_for_project(&canonical_dir).await {
        return Err(ApiError::from(DaemonError::Acp(AcpError::TurnInProgress)));
    }

    let diff = session.engine.restore_snapshot(&link.pre_snapshot_id)?;
    session.refresh_hashes()?;

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);
    drop(_project_gate_guard);

    Ok(Json(TxResponse {
        project_dir: project_dir_str,
        base_revision,
        revision,
        diff,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalMcpQuery {
    config_dir: Option<String>,
}

fn has_project_file_in_ancestors(path: &Path) -> bool {
    path.ancestors().any(|ancestor| {
        !ancestor.as_os_str().is_empty() && ancestor.join(PROJECT_FILE_NAME).exists()
    })
}

/// Returns `true` when `cfg_dir` is a Project root or lies below one, lexically or through
/// symlinks, whether or not `cfg_dir` itself exists yet.
fn is_config_dir_inside_project(cfg_dir: &Path) -> bool {
    let normalized: PathBuf = cfg_dir.components().collect();
    let effective = if normalized.is_absolute() {
        normalized
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(&normalized)
    } else {
        normalized
    };
    if has_project_file_in_ancestors(&effective) {
        return true;
    }
    effective
        .ancestors()
        .find(|ancestor| !ancestor.as_os_str().is_empty() && ancestor.exists())
        .and_then(|existing_ancestor| fs::canonicalize(existing_ancestor).ok())
        .is_some_and(|canonical| has_project_file_in_ancestors(&canonical))
}

fn ensure_external_mcp_config_dir_not_project(cfg_dir: &Path) -> Result<(), DaemonError> {
    if is_config_dir_inside_project(cfg_dir) {
        return Err(DaemonError::Acp(AcpError::InvalidExternalMcp {
            field: "config_dir",
            reason: "External MCP configuration cannot be stored inside a Project directory"
                .to_string(),
        }));
    }
    Ok(())
}

fn resolve_external_mcp_config_dir(
    state: &AppState,
    req_override: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    let cfg_dir = state.resolve_effective_config_dir(req_override)?;
    ensure_external_mcp_config_dir_not_project(&cfg_dir)?;
    Ok(cfg_dir)
}

async fn mutate_external_mcp_registry<T, F>(
    state: &AppState,
    config_dir: Option<&str>,
    op_label: &'static str,
    mutate: F,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut ExternalMcpRegistry) -> Result<T, AcpError> + Send + 'static,
{
    let cfg_dir = resolve_external_mcp_config_dir(state, config_dir)?;
    let out = {
        let _lock = state.external_mcp_lock.lock().await;
        tokio::task::spawn_blocking(move || -> Result<T, AcpError> {
            let mut registry = ExternalMcpRegistry::load(&cfg_dir)?;
            let result = mutate(&mut registry)?;
            let _ = registry.save(&cfg_dir)?;
            Ok(result)
        })
        .await
        .map_err(|err| {
            ApiError(DaemonError::Transport {
                reason: format!("external MCP {op_label} task failed: {err}"),
            })
        })?
        .map_err(|err| ApiError(DaemonError::Acp(err)))?
    };
    state.chats.invalidate_idle_sessions().await;
    Ok(out)
}

async fn handle_list_external_mcp(
    State(state): State<AppState>,
    Query(query): Query<ExternalMcpQuery>,
) -> Result<Json<ExternalMcpListResponse>, ApiError> {
    let cfg_dir = resolve_external_mcp_config_dir(&state, query.config_dir.as_deref())?;
    let _lock = state.external_mcp_lock.lock().await;
    let servers = tokio::task::spawn_blocking(move || -> Result<_, AcpError> {
        let registry = ExternalMcpRegistry::load(&cfg_dir)?;
        Ok(registry.redacted_servers())
    })
    .await
    .map_err(|err| {
        ApiError(DaemonError::Transport {
            reason: format!("external MCP list task failed: {err}"),
        })
    })?
    .map_err(|err| ApiError(DaemonError::Acp(err)))?;
    Ok(Json(ExternalMcpListResponse { servers }))
}

async fn handle_upsert_external_mcp(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExternalMcpServerResponse>, ApiError> {
    let req: ExternalMcpUpsertRequest = read_bounded_body_json(body).await?;
    req.server.validate().map_err(DaemonError::Acp)?;
    let server_to_upsert = req.server;
    let preserve_existing_secrets = req.preserve_existing_secrets;

    let (server, servers) = mutate_external_mcp_registry(
        &state,
        req.config_dir.as_deref(),
        "upsert",
        move |registry| {
            let redacted = if preserve_existing_secrets {
                registry
                    .upsert_preserving_secrets(server_to_upsert)?
                    .redacted()
            } else {
                let redacted = server_to_upsert.redacted();
                registry.upsert(server_to_upsert)?;
                redacted
            };
            Ok((redacted, registry.redacted_servers()))
        },
    )
    .await?;
    Ok(Json(ExternalMcpServerResponse { server, servers }))
}

async fn handle_toggle_external_mcp(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExternalMcpServerResponse>, ApiError> {
    let req: ExternalMcpToggleRequest = read_bounded_body_json(body).await?;
    let name = req.name;
    let enabled = req.enabled;

    let (server, servers) = mutate_external_mcp_registry(
        &state,
        req.config_dir.as_deref(),
        "toggle",
        move |registry| {
            let updated = registry.set_enabled(&name, enabled)?.redacted();
            Ok((updated, registry.redacted_servers()))
        },
    )
    .await?;
    Ok(Json(ExternalMcpServerResponse { server, servers }))
}

async fn handle_delete_external_mcp(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExternalMcpDeleteResponse>, ApiError> {
    let req: ExternalMcpDeleteRequest = read_bounded_body_json(body).await?;
    let name = req.name;

    let (deleted, servers) = mutate_external_mcp_registry(
        &state,
        req.config_dir.as_deref(),
        "delete",
        move |registry| {
            let removed = registry.remove(&name)?;
            Ok((removed.name, registry.redacted_servers()))
        },
    )
    .await?;
    Ok(Json(ExternalMcpDeleteResponse { deleted, servers }))
}

async fn handle_export_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExportJobResponse>, ApiError> {
    let req: ExportStartRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let project = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        session.engine.project().clone()
    };
    let resp = state.exports.start_export(
        canonical_dir,
        project,
        &req,
        Arc::clone(&state.offscreen_gpu),
        state.ws_tx.clone(),
    )?;
    Ok(Json(resp))
}

async fn handle_export_list(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExportJobListResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    Ok(Json(state.exports.list_exports(&canonical_dir)))
}

async fn handle_export_get(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExportJobResponse>, ApiError> {
    let req: ExportJobRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.exports.get_export(&canonical_dir, &req.job_id)?;
    Ok(Json(resp))
}

async fn handle_export_cancel(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ExportCancelResponse>, ApiError> {
    let req: ExportJobRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state
        .exports
        .cancel_export(&canonical_dir, &req.job_id, &state.ws_tx)?;
    Ok(Json(resp))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsQuery {
    config_dir: Option<String>,
}

/// Resolves the User Secret Store directory for `/v1/secrets*`, refusing Project folders.
fn resolve_secrets_config_dir(
    state: &AppState,
    req_override: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    let cfg_dir = state.resolve_effective_config_dir(req_override)?;
    if is_config_dir_inside_project(&cfg_dir) {
        return Err(DaemonError::InvalidSecretRequest {
            reason: "secrets cannot be stored inside a Project directory",
        });
    }
    Ok(cfg_dir)
}

async fn handle_list_secrets(
    State(state): State<AppState>,
    Query(query): Query<SecretsQuery>,
) -> Result<Json<SecretsListResponse>, ApiError> {
    let cfg_dir = resolve_secrets_config_dir(&state, query.config_dir.as_deref())?;
    let store = UserSecretStore::load_from_config_dir(&cfg_dir)?;
    Ok(Json(SecretsListResponse {
        secrets: store.list_metadata(),
    }))
}

async fn handle_set_secret(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SetSecretResponse>, ApiError> {
    let req: SetSecretRequest = read_bounded_body_json(body).await?;
    let cfg_dir = resolve_secrets_config_dir(&state, req.config_dir.as_deref())?;
    let _guard = state.secrets_write_lock.lock().await;
    let mut store = UserSecretStore::load_from_config_dir(&cfg_dir)?;
    let secret = store.set_secret(&req.key, &req.value)?;
    let _ = store.save_atomic(&cfg_dir)?;
    let secrets = store.list_metadata();
    Ok(Json(SetSecretResponse { secret, secrets }))
}

async fn handle_check_secret(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<SecretPresenceResponse>, ApiError> {
    let req: SecretKeyRequest = read_bounded_body_json(body).await?;
    zonda_plugin::validate_secret_key_name(&req.key)?;
    let cfg_dir = resolve_secrets_config_dir(&state, req.config_dir.as_deref())?;
    let store = UserSecretStore::load_from_config_dir(&cfg_dir)?;
    let present = store.has_secret(&req.key);
    Ok(Json(SecretPresenceResponse {
        key: req.key,
        present,
    }))
}

async fn handle_delete_secret(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<DeleteSecretResponse>, ApiError> {
    let req: SecretKeyRequest = read_bounded_body_json(body).await?;
    let cfg_dir = resolve_secrets_config_dir(&state, req.config_dir.as_deref())?;
    let _guard = state.secrets_write_lock.lock().await;
    let mut store = UserSecretStore::load_from_config_dir(&cfg_dir)?;
    let deleted = store.delete_secret(&req.key)?;
    if deleted {
        let _ = store.save_atomic(&cfg_dir)?;
    }
    let secrets = store.list_metadata();
    Ok(Json(DeleteSecretResponse {
        key: req.key,
        deleted,
        secrets,
    }))
}

pub(crate) async fn start_media_job_for_state(
    state: &AppState,
    req: &MediaJobStartRequest,
) -> Result<MediaJobResponse, DaemonError> {
    validate_identifier(&req.tool_id, "tool_id")?;
    // Coordinate with `delete_project_tool` under `registry_lock` so starting a Media Job and
    // verifying active-job guards before trashing a project directory are atomic.
    let _reg_guard = state.registry_lock.lock().await;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let cfg_dir = match req.config_dir.as_deref() {
        Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
        None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
    };
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;
    let resolved = registry
        .media_tool(&req.tool_id)
        .cloned()
        .ok_or_else(|| PluginError::ToolNotFound {
            tool_id: req.tool_id.clone(),
        })?;
    if resolved.tool.kind == zonda_plugin::MediaToolKind::AudioSynth {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "AudioSynth Media Tools must be invoked via /v1/media-tools/audio-synth (or MCP audio_synth)",
        });
    }
    if matches!(resolved.tool.kind, MediaToolKind::InpaintEdit) {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tools must be started via POST /v1/media-jobs/inpaint or MCP inpaint_edit",
        });
    }
    if req.params.contains_key(PARAM_MASK_PATH) {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "generic media job params cannot supply mask_path directly",
        });
    }

    crate::media_job::validate_generic_start_request(&resolved.tool, req, state.http_policy)?;

    let input_media_path = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        resolve_optional_input_media(
            &canonical_dir,
            session.engine.project(),
            req.media_id.as_deref(),
        )?
    };

    state.media_jobs.start_job(
        state.clone(),
        canonical_dir,
        cfg_dir,
        resolved.tool,
        req,
        input_media_path,
    )
}

async fn handle_media_job_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: MediaJobStartRequest = read_bounded_body_json(body).await?;
    let resp = start_media_job_for_state(&state, &req).await?;
    Ok(Json(resp))
}

pub(crate) async fn start_inpaint_job_for_state(
    state: &AppState,
    req: &InpaintMediaJobRequest,
    turn_context: Option<zonda_acp::TurnSnapshotContext>,
) -> Result<MediaJobResponse, DaemonError> {
    req.request.validate()?;

    // Phase 1: short-locked metadata resolution (no disk image I/O or mask rasterization under locks).
    let (canonical_dir, cfg_dir, resolved_tool, target_meta) = {
        let _reg_guard = state.registry_lock.lock().await;
        let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
        let cfg_dir = match req.config_dir.as_deref() {
            Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
            None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
        };
        let registry = state
            .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
            .await?;

        let resolved_tool = match req.request.tool_id.as_deref() {
            Some(tool_id) => {
                let found = registry
                    .media_tool(tool_id)
                    .cloned()
                    .ok_or_else(|| PluginError::ToolNotFound {
                        tool_id: tool_id.to_string(),
                    })?;
                match found.tool.kind {
                    MediaToolKind::InpaintEdit => found,
                    MediaToolKind::Transcribe
                    | MediaToolKind::ImageGen
                    | MediaToolKind::MatteSegment
                    | MediaToolKind::AudioSynth
                    | MediaToolKind::VideoGen => {
                        return Err(DaemonError::InvalidMediaToolRequest {
                            reason: "selected media tool is not an inpaint_edit tool",
                        });
                    }
                }
            }
            None => registry
                .media_tools()
                .into_iter()
                .find(|t| matches!(t.tool.kind, MediaToolKind::InpaintEdit))
                .cloned()
                .ok_or(DaemonError::InvalidMediaToolRequest {
                    reason: "no inpaint_edit media tool plugin is registered",
                })?,
        };

        let target_meta = {
            let mut session = session_lock.lock().await;
            state.reload_session_and_notify(&canonical_dir, &mut session)?;
            resolve_inpaint_target_metadata(&canonical_dir, session.engine.project(), &req.request)?
        };
        (canonical_dir, cfg_dir, resolved_tool, target_meta)
    };

    // Phase 2: off-lock header-only source image probe & bounded synchronous CacheMaskPath validation.
    let src_path_for_probe = target_meta.source_image_path.clone();
    let dir_for_mask = canonical_dir.clone();
    let cache_mask_path_opt = match &req.request.mask {
        zonda_proto::InpaintMask::CacheMaskPath { path } => Some(path.clone()),
        zonda_proto::InpaintMask::NormalizedRects { .. }
        | zonda_proto::InpaintMask::BrushStrokes { .. } => None,
    };
    let (source_width, source_height, prefetched_cache_mask_bytes) =
        if let Some(rel_path) = cache_mask_path_opt {
            state
                .media_jobs
                .run_with_cache_mask_decode_permit(move || {
                    let (w, h) = probe_image_dimensions_bounded(&src_path_for_probe)?;
                    let prefetched = read_checked_cache_mask(&dir_for_mask, &rel_path, w, h)?;
                    Ok((w, h, Some(prefetched)))
                })
                .await?
        } else {
            let (w, h) = tokio::task::spawn_blocking(move || {
                probe_image_dimensions_bounded(&src_path_for_probe)
            })
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("inpaint pre-flight image probe task failed: {err}"),
            })??;
            (w, h, None)
        };

    let mode = req.request.effective_mode();
    let prompt_str = req.request.normalized_prompt().unwrap_or("").to_string();

    // Host-resolved paths (`input_image_path` and `mask_path`) are supplied via `MediaJobExecutionSpec`
    // and `TempInpaintMaskGuard` (never via caller-style `params`) so reserved host path keys remain
    // strictly tamper-proof.
    let mut params = BTreeMap::new();
    params.insert(
        PARAM_PROMPT.to_string(),
        serde_json::Value::String(prompt_str),
    );
    params.insert(
        PARAM_MODE.to_string(),
        serde_json::Value::String(mode.as_str().to_string()),
    );
    if let Some(seed) = req.request.seed {
        params.insert(PARAM_SEED.to_string(), serde_json::Value::Number(seed.into()));
    } else {
        params.insert(PARAM_SEED.to_string(), serde_json::Value::Null);
    }

    let inpaint_ctx = InpaintJobContext {
        mode,
        apply_mode: req.request.apply_mode,
        source_asset_id: target_meta.source_asset_id,
        source_width,
        source_height,
        mask: req.request.mask.clone(),
        prefetched_cache_mask_bytes,
        sanitized_prompt: req.request.normalized_prompt().map(ToOwned::to_owned),
        seed: req.request.seed,
        mask_kind: req.request.mask.kind_str(),
        layer_target: target_meta.layer_target,
        turn_context,
    };

    // Phase 3: atomic registration under `registry_lock` coordinating with `delete_project_tool`.
    let _reg_guard = state.registry_lock.lock().await;
    let (canonical_dir_p3, _) = state.get_or_open_session(&req.project_dir).await?;
    if canonical_dir_p3 != canonical_dir {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "project directory changed during inpaint pre-flight validation",
        });
    }
    state.media_jobs.start_job_with_inpaint(
        state.clone(),
        canonical_dir_p3,
        cfg_dir,
        resolved_tool.tool,
        params,
        Some(target_meta.source_image_path),
        Some(inpaint_ctx),
    )
}

async fn handle_media_job_inpaint(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: InpaintMediaJobRequest = read_bounded_body_json(body).await?;
    let resp = start_inpaint_job_for_state(&state, &req, None).await?;
    Ok(Json(resp))
}

pub(crate) async fn start_video_gen_for_state(
    state: &AppState,
    req: &VideoGenStartRequest,
    turn_context: Option<TurnSnapshotContext>,
) -> Result<MediaJobResponse, DaemonError> {
    validate_no_traversal(Path::new(&req.project_dir))?;
    if let Some(cfg) = req.config_dir.as_deref() {
        validate_no_traversal(Path::new(cfg))?;
    }
    req.request.validate()?;

    let _reg_guard = state.registry_lock.lock().await;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let cfg_dir = match req.config_dir.as_deref() {
        Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
        None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
    };
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let resolved_tool = if let Some(explicit_id) = req.request.tool_id.as_deref() {
        let resolved = registry
            .media_tool(explicit_id)
            .cloned()
            .ok_or_else(|| PluginError::ToolNotFound {
                tool_id: explicit_id.to_string(),
            })?;
        if resolved.tool.kind != MediaToolKind::VideoGen {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "selected Media Tool does not implement kind `video_gen`",
            });
        }
        resolved.tool
    } else {
        let mut video_tools: Vec<_> = registry
            .media_tools()
            .into_iter()
            .filter(|t| t.tool.kind == MediaToolKind::VideoGen)
            .collect();
        // Prefer higher-precedence PluginSource (ProjectLocal > Global > BuiltIn), then
        // user-configured custom tools over the unconfigured built-in starter.
        video_tools.sort_by_key(|t| {
            (
                std::cmp::Reverse(t.source),
                u8::from(t.tool.id == BUILTIN_VIDEO_GEN_STARTER_TOOL_ID),
                t.tool.id.clone(),
            )
        });
        video_tools
            .first()
            .map(|t| t.tool.clone())
            .ok_or_else(|| PluginError::ToolNotFound {
                tool_id: BUILTIN_VIDEO_GEN_STARTER_TOOL_ID.to_string(),
            })?
    };

    validate_video_gen_manifest(&resolved_tool, state.http_policy)?;

    let (ref_image_path, end_frame_path) = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let project = session.engine.project();
        let ref_img = resolve_optional_reference_image(
            &canonical_dir,
            project,
            req.request.reference_image_asset_id.as_deref(),
            "video_gen.reference_image_asset_id",
        )?;
        let end_img = resolve_optional_reference_image(
            &canonical_dir,
            project,
            req.request.end_frame_asset_id.as_deref(),
            "video_gen.end_frame_asset_id",
        )?;
        validate_video_gen_placement_preflight(
            project,
            req.request.deliverable_id.as_deref(),
            req.request.track_id.as_deref(),
        )?;
        (ref_img, end_img)
    };

    state.media_jobs.start_video_gen_job(
        state.clone(),
        canonical_dir,
        cfg_dir,
        resolved_tool,
        req.request.clone(),
        ref_image_path,
        end_frame_path,
        turn_context,
    )
}

async fn handle_video_gen_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: VideoGenStartRequest = read_bounded_body_json(body).await?;
    let resp = start_video_gen_for_state(&state, &req, None).await?;
    Ok(Json(resp))
}

pub(crate) async fn start_matte_segment_job_for_state(
    state: &AppState,
    req: &MatteSegmentJobStartRequest,
    turn_context: Option<TurnSnapshotContext>,
) -> Result<
    (
        MediaJobResponse,
        oneshot::Receiver<Result<zonda_proto::MatteSegmentResult, DaemonError>>,
    ),
    DaemonError,
> {
    let proto_req = req.to_proto_request();
    proto_req.validate()?;
    validate_no_traversal(Path::new(&req.project_dir))?;
    if let Some(cfg) = req.config_dir.as_deref() {
        validate_no_traversal(Path::new(cfg))?;
    }

    let _reg_guard = state.registry_lock.lock().await;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let cfg_dir = match req.config_dir.as_deref() {
        Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
        None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
    };
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let tool = if let Some(tid) = proto_req.tool_id.as_deref() {
        let resolved = registry
            .media_tool(tid)
            .cloned()
            .ok_or_else(|| PluginError::ToolNotFound {
                tool_id: tid.to_string(),
            })?;
        if resolved.tool.kind != MediaToolKind::MatteSegment {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "selected media tool does not support matte_segment",
            });
        }
        resolved.tool
    } else {
        let matte_tools = registry.media_tools_by_kind(MediaToolKind::MatteSegment);
        matte_tools
            .first()
            .map(|resolved| resolved.tool.clone())
            .ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "no matte_segment media tool is configured",
            })?
    };

    let (source_asset_id, source_path, layer_target) = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        resolve_matte_segment_target(&canonical_dir, session.engine.project(), &proto_req)?
    };

    let mut params = BTreeMap::new();
    let hint_json = match proto_req.foreground_hint {
        Some(hint) => {
            serde_json::to_string(&hint).map_err(|source| DaemonError::MalformedJson { source })?
        }
        None => "null".to_string(),
    };
    params.insert("hint_json".to_string(), serde_json::Value::String(hint_json));
    if let Ok(mode_val) = serde_json::to_value(proto_req.apply_mode) {
        params.insert("apply_mode".to_string(), mode_val);
    }
    if let Some(hint) = proto_req.foreground_hint
        && let Ok(hint_val) = serde_json::to_value(hint)
    {
        params.insert("foreground_hint".to_string(), hint_val);
    }

    state.media_jobs.start_matte_segment_job(
        state.clone(),
        canonical_dir,
        cfg_dir,
        tool,
        params,
        source_asset_id,
        source_path,
        proto_req.apply_mode,
        layer_target,
        turn_context,
    )
}

async fn handle_matte_segment_job_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: MatteSegmentJobStartRequest = read_bounded_body_json(body).await?;
    let (resp, _completion_rx) = start_matte_segment_job_for_state(&state, &req, None).await?;
    Ok(Json(resp))
}

pub(crate) async fn start_image_gen_job_for_state(
    state: &AppState,
    req: &ImageGenJobStartRequest,
    turn_context: Option<TurnSnapshotContext>,
) -> Result<
    (
        MediaJobResponse,
        PathBuf,
        oneshot::Receiver<Result<ImageGenResult, DaemonError>>,
        u64,
    ),
    DaemonError,
> {
    req.request.validate()?;
    validate_no_traversal(Path::new(&req.project_dir))?;
    if let Some(cfg) = req.config_dir.as_deref() {
        validate_no_traversal(Path::new(cfg))?;
    }

    // Coordinate with `delete_project_tool` under `registry_lock` so starting a Media Job and
    // checking active-job guards before trashing a project directory are atomic.
    let _reg_guard = state.registry_lock.lock().await;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let cfg_dir = match req.config_dir.as_deref() {
        Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
        None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
    };
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let resolved_tool = match req.request.tool_id.as_deref() {
        Some(explicit_id) => {
            let found = registry
                .media_tool(explicit_id)
                .cloned()
                .ok_or_else(|| PluginError::ToolNotFound {
                    tool_id: explicit_id.to_string(),
                })?;
            match found.tool.kind {
                MediaToolKind::ImageGen => found.tool,
                MediaToolKind::Transcribe
                | MediaToolKind::MatteSegment
                | MediaToolKind::AudioSynth
                | MediaToolKind::VideoGen
                | MediaToolKind::InpaintEdit => {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "specified tool_id does not implement the image_gen capability",
                    });
                }
            }
        }
        None => {
            let image_tools: Vec<_> = registry
                .media_tools()
                .into_iter()
                .filter(|t| t.tool.kind == MediaToolKind::ImageGen)
                .collect();
            match image_tools.as_slice() {
                [] => {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "no image_gen media tool is configured; install a declarative image_gen manifest and configure its key in Providers & Keys",
                    });
                }
                [single] => single.tool.clone(),
                _ => {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "multiple image_gen media tools are installed; specify an explicit tool_id",
                    });
                }
            }
        }
    };

    let tool_timeout_ms = match resolved_tool.effective_backend() {
        MediaToolBackend::Subprocess(cfg) => cfg.timeout_ms,
        MediaToolBackend::HttpAsync(cfg) => cfg.timeout_ms,
    };

    let reference_paths = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let project = session.engine.project();

        let mut refs = Vec::with_capacity(req.request.reference_asset_ids.len());
        for ref_id in &req.request.reference_asset_ids {
            let media = project.media.get(ref_id).ok_or_else(|| {
                DaemonError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: ref_id.clone(),
                })
            })?;
            let resolved = resolve_smart_media_path(&canonical_dir, media)?;
            if !resolved.is_file() {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "reference Smart Media backing file does not exist on disk",
                });
            }
            refs.push(resolved);
        }

        if let Some(target) = &req.request.placement {
            let _ = resolve_image_gen_placement(project, target)?;
        }
        refs
    };

    let (resp, completion_rx) = state.media_jobs.start_image_gen_job(
        state.clone(),
        canonical_dir.clone(),
        cfg_dir,
        resolved_tool,
        &req.request,
        ImageGenJobOptions {
            placement: req.request.placement.clone(),
            reference_paths,
            turn_context,
        },
    )?;

    Ok((resp, canonical_dir, completion_rx, tool_timeout_ms))
}

pub(crate) async fn run_image_gen_for_state(
    state: &AppState,
    project_dir: &Path,
    request: ImageGenRequest,
    turn_context: Option<TurnSnapshotContext>,
    config_dir: Option<String>,
) -> Result<ImageGenResult, DaemonError> {
    let start_req = ImageGenJobStartRequest {
        project_dir: project_dir.to_string_lossy().into_owned(),
        request,
        config_dir,
    };
    let (resp, canonical_dir, completion_rx, tool_timeout_ms) =
        start_image_gen_job_for_state(state, &start_req, turn_context).await?;
    let wait_budget = Duration::from_millis(tool_timeout_ms.saturating_add(30_000));
    match tokio::time::timeout(wait_budget, completion_rx).await {
        Ok(Ok(res)) => res,
        Ok(Err(_)) => Err(DaemonError::Transport {
            reason: "image_gen worker exited before reporting completion".to_string(),
        }),
        Err(_) => {
            let _ = state
                .media_jobs
                .cancel_job(&canonical_dir, resp.job.job_id.as_str(), &state.ws_tx);
            Err(DaemonError::Transport {
                reason: format!(
                    "image_gen job timed out after {} ms",
                    wait_budget.as_millis()
                ),
            })
        }
    }
}

async fn handle_image_gen_job_start(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: ImageGenJobStartRequest = read_bounded_body_json(body).await?;
    let (resp, _canonical_dir, _completion_rx, _timeout_ms) =
        start_image_gen_job_for_state(&state, &req, None).await?;
    Ok(Json(resp))
}

async fn handle_media_job_list(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobListResponse>, ApiError> {
    let req: ProjectDirRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    Ok(Json(state.media_jobs.list_jobs(&canonical_dir)))
}

async fn handle_media_job_get(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobResponse>, ApiError> {
    let req: MediaJobRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.media_jobs.get_job(&canonical_dir, &req.job_id)?;
    Ok(Json(resp))
}

async fn handle_media_job_cancel(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<MediaJobCancelResponse>, ApiError> {
    let req: MediaJobRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state
        .media_jobs
        .cancel_job(&canonical_dir, &req.job_id, &state.ws_tx)?;
    Ok(Json(resp))
}

async fn handle_audio_synth(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<AudioSynthResponse>, ApiError> {
    let req: AudioSynthDaemonRequest = read_bounded_body_json(body).await?;
    let resp = run_audio_synth_for_state(
        &state,
        &req.project_dir,
        req.request,
        req.config_dir.as_deref(),
        None,
    )
    .await?;
    Ok(Json(resp))
}

async fn handle_shutdown(State(state): State<AppState>) -> Json<ShutdownResponse> {
    let _ = state.shutdown_tx.send(true);
    Json(ShutdownResponse {
        status: "shutting_down".to_string(),
    })
}

async fn handle_ws(
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let filter_project = match query.project {
        Some(raw) => {
            let path = PathBuf::from(&raw);
            validate_no_traversal(&path)?;
            let normalized = if path.exists() {
                fs::canonicalize(&path).map_err(|source| DaemonError::Io { path, source })?
            } else {
                path
            };
            Some(normalized.to_string_lossy().into_owned())
        }
        None => None,
    };

    // Subscribe BEFORE completing upgrade so no diffs are missed after handshake.
    let rx = state.ws_tx.subscribe();
    let shutdown_rx = state.shutdown_tx.subscribe();
    let ws_state = state;

    Ok(ws.on_upgrade(move |socket| {
        run_ws_connection(socket, ws_state, filter_project, rx, shutdown_rx)
    }))
}

struct ActiveWsProjectGuard {
    active_ws_projects: Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>,
    project_dir: PathBuf,
}

impl ActiveWsProjectGuard {
    fn register(
        active_ws_projects: Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>,
        project_dir: PathBuf,
    ) -> Self {
        {
            let mut guard = active_ws_projects
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let count = guard.entry(project_dir.clone()).or_insert(0);
            *count = count.saturating_add(1);
        }
        Self {
            active_ws_projects,
            project_dir,
        }
    }
}

impl Drop for ActiveWsProjectGuard {
    fn drop(&mut self) {
        let mut guard = self
            .active_ws_projects
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = guard.get_mut(&self.project_dir) {
            if *count <= 1 {
                let _ = guard.remove(&self.project_dir);
            } else {
                *count -= 1;
            }
        }
    }
}

async fn run_ws_connection(
    mut socket: WebSocket,
    state: AppState,
    filter_project: Option<String>,
    mut rx: broadcast::Receiver<WsServerMessage>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let _ws_project_guard = filter_project.as_ref().map(|dir| {
        ActiveWsProjectGuard::register(Arc::clone(&state.active_ws_projects), PathBuf::from(dir))
    });
    let hello = WsServerMessage::Hello {
        protocol_version: DAEMON_PROTOCOL_VERSION,
        subscribed_project: filter_project.clone(),
    };
    if let Ok(text) = serde_json::to_string(&hello)
        && socket.send(AxumWsMessage::Text(text.into())).await.is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    let _ = socket.send(AxumWsMessage::Close(None)).await;
                    break;
                }
            }
            recv = rx.recv() => {
                match recv {
                    Ok(msg) => {
                        let matches = match (&filter_project, &msg) {
                            (None, _) => true,
                            (Some(target), WsServerMessage::Diff { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::ResyncRequired { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::AgentEvent { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::PermissionRequest { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::ChatSessionConfigUpdated { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::ExportJobEvent { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::TurnReceiptUpdated { project_dir, .. }) => project_dir == target,
                            (Some(target), WsServerMessage::MediaJobEvent { project_dir, .. }) => project_dir == target,
                            (Some(_), WsServerMessage::Hello { .. })
                            | (Some(_), WsServerMessage::SwitchProjectRequested { .. })
                            | (Some(_), WsServerMessage::ProjectsListUpdated) => true,
                        };
                        if matches
                            && let Ok(text) = serde_json::to_string(&msg)
                            && socket.send(AxumWsMessage::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let latest_revision = match &filter_project {
                            Some(dir) => {
                                let path = PathBuf::from(dir);
                                let session_opt = {
                                    let map = state.sessions.lock().await;
                                    map.get(&path).cloned()
                                };
                                match session_opt {
                                    Some(session_lock) => {
                                        session_lock.lock().await.engine.revision()
                                    }
                                    None => 0,
                                }
                            }
                            None => 0,
                        };
                        let resync = WsServerMessage::ResyncRequired {
                            project_dir: filter_project.clone().unwrap_or_default(),
                            latest_revision,
                        };
                        if let Ok(text) = serde_json::to_string(&resync)
                            && socket.send(AxumWsMessage::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(AxumWsMessage::Ping(payload))) => {
                        if socket.send(AxumWsMessage::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(AxumWsMessage::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

async fn read_bounded_optional_body_json<T: serde::de::DeserializeOwned + Default>(
    body: Body,
) -> Result<T, DaemonError> {
    let bytes = axum::body::to_bytes(body, DEFAULT_MAX_PROTO_JSON_BYTES)
        .await
        .map_err(|err| {
            let boxed = err.into_inner();
            if boxed.is::<http_body_util::LengthLimitError>() {
                DaemonError::PayloadTooLarge {
                    actual: DEFAULT_MAX_PROTO_JSON_BYTES.saturating_add(1),
                    max: DEFAULT_MAX_PROTO_JSON_BYTES,
                }
            } else {
                DaemonError::Transport {
                    reason: format!("failed to read HTTP request body: {boxed}"),
                }
            }
        })?;
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    decode_bounded_json(&bytes)
}

pub(crate) async fn read_bounded_body_json<T: serde::de::DeserializeOwned>(
    body: Body,
) -> Result<T, DaemonError> {
    let bytes = axum::body::to_bytes(body, DEFAULT_MAX_PROTO_JSON_BYTES)
        .await
        .map_err(|err| {
            let boxed = err.into_inner();
            if boxed.is::<http_body_util::LengthLimitError>() {
                DaemonError::PayloadTooLarge {
                    actual: DEFAULT_MAX_PROTO_JSON_BYTES.saturating_add(1),
                    max: DEFAULT_MAX_PROTO_JSON_BYTES,
                }
            } else {
                DaemonError::Transport {
                    reason: format!("failed to read HTTP request body: {boxed}"),
                }
            }
        })?;
    decode_bounded_json(&bytes)
}

pub(crate) struct ApiError(DaemonError);

impl From<DaemonError> for ApiError {
    fn from(value: DaemonError) -> Self {
        Self(value)
    }
}

impl From<DocError> for ApiError {
    fn from(value: DocError) -> Self {
        Self(DaemonError::Doc(value))
    }
}

impl From<zonda_proto::ProtoError> for ApiError {
    fn from(value: zonda_proto::ProtoError) -> Self {
        Self(DaemonError::Proto(value))
    }
}

impl From<EngineError> for ApiError {
    fn from(value: EngineError) -> Self {
        Self(DaemonError::Engine(value))
    }
}

impl From<PluginError> for ApiError {
    fn from(value: PluginError) -> Self {
        Self(DaemonError::Plugin(value))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        use zonda_acp::AcpError;

        let status = match &self.0 {
            DaemonError::PayloadTooLarge { .. }
            | DaemonError::MediaToolOutputTooLarge { .. }
            | DaemonError::Doc(DocError::FileTooLarge { .. })
            | DaemonError::Engine(EngineError::Doc(DocError::FileTooLarge { .. }))
            | DaemonError::Plugin(
                PluginError::ManifestTooLarge { .. }
                | PluginError::OutputTooLarge { .. }
                | PluginError::SkillTooLarge { .. }
                | PluginError::ShaderTooLarge { .. },
            )
            | DaemonError::Media(MediaError::AudioLimitExceeded { .. })
            | DaemonError::Render(
                RenderError::Doc(DocError::FileTooLarge { .. })
                | RenderError::ShaderTooLarge { .. },
            )
            | DaemonError::Acp(AcpError::FileTooLarge { .. } | AcpError::MessageTooLarge { .. }) => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            DaemonError::MediaToolTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            DaemonError::Plugin(
                PluginError::PresetNotFound { .. }
                | PluginError::BrandKitNotFound { .. }
                | PluginError::ToolNotFound { .. }
                | PluginError::SkillNotFound { .. }
                | PluginError::CopyGuideNotFound { .. }
                | PluginError::CopyTemplateNotFound { .. }
                | PluginError::CaptionStyleNotFound { .. }
                | PluginError::ShaderNotFound { .. },
            )
            | DaemonError::CopyDocNotFound { .. }
            | DaemonError::ExportJobNotFound { .. }
            | DaemonError::MediaJobNotFound { .. }
            | DaemonError::Media(
                MediaError::MediaNotFound { .. }
                | MediaError::MissingSource { .. }
                | MediaError::RelinkCandidateNotFound { .. },
            )
            | DaemonError::Engine(EngineError::SnapshotNotFound { .. })
            | DaemonError::Acp(
                AcpError::ThreadNotFound { .. }
                | AcpError::HostNotFound { .. }
                | AcpError::UnknownPermissionRequest { .. }
                | AcpError::ExternalMcpNotFound { .. },
            ) => {
                StatusCode::NOT_FOUND
            }
            DaemonError::Doc(DocError::Io { source, .. })
            | DaemonError::Engine(EngineError::Doc(DocError::Io { source, .. }))
            | DaemonError::Plugin(PluginError::Io { source, .. })
            | DaemonError::Media(MediaError::Io { source, .. })
            | DaemonError::Render(
                RenderError::Io { source, .. } | RenderError::Doc(DocError::Io { source, .. }),
            )
            | DaemonError::Acp(AcpError::Io { source, .. })
            | DaemonError::Io { source, .. }
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                StatusCode::NOT_FOUND
            }
            DaemonError::Doc(_)
            | DaemonError::Proto(_)
            | DaemonError::Engine(_)
            | DaemonError::Plugin(_)
            | DaemonError::Media(
                MediaError::Doc(_)
                | MediaError::Time(_)
                | MediaError::NoVideoStream { .. }
                | MediaError::NoAudioStream { .. }
                | MediaError::OpenFailed { .. }
                | MediaError::InvalidDimensions { .. }
                | MediaError::UnsupportedFormat { .. }
                | MediaError::KindMismatch { .. }
                | MediaError::ChecksumMismatch { .. }
                | MediaError::BatchLimitExceeded { .. },
            )
            | DaemonError::Render(
                RenderError::Doc(_)
                | RenderError::InvalidDimensions { .. }
                | RenderError::InvalidBufferLength { .. }
                | RenderError::ImageDimensionMismatch { .. }
                | RenderError::InvalidTextLayer { .. }
                | RenderError::TextLayoutExceededLimits { .. }
                | RenderError::ImageDecode { .. },
            )
            | DaemonError::InvalidMediaToolRequest { .. }
            | DaemonError::InvalidSecretRequest { .. }
            | DaemonError::MissingSecretReference { .. }
            | DaemonError::InvalidCopyGuideRequest { .. }
            | DaemonError::InvalidMediaRequest { .. }
            | DaemonError::Acp(
                AcpError::InvalidProfile { .. }
                | AcpError::InvalidExternalMcp { .. }
                | AcpError::TooManyExternalMcpServers { .. }
                | AcpError::MissingExternalMcpSecret { .. }
                | AcpError::InvalidContext { .. }
                | AcpError::InvalidThreadId { .. }
                | AcpError::PathTraversal { .. }
                | AcpError::NotAFile { .. }
                | AcpError::NotADirectory { .. }
                | AcpError::NestingTooDeep { .. }
                | AcpError::TooManyTurns { .. }
                | AcpError::UnsupportedSchemaVersion { .. }
                | AcpError::ThreadIdMismatch { .. }
                | AcpError::InvalidUtf8 { .. }
                | AcpError::MalformedJson { .. }
                | AcpError::PermissionOptionNotOffered { .. }
                | AcpError::InvalidConfigOption { .. }
                | AcpError::AttachmentRejected { .. }
                | AcpError::HostRejected { .. },
            )
            | DaemonError::InvalidChatPrompt { .. }
            | DaemonError::InvalidExportRequest { .. }
            | DaemonError::InvalidProjectLifecycle { .. }
            | DaemonError::NotAFile { .. }
            | DaemonError::MalformedJson { .. }
            | DaemonError::InvalidUtf8 { .. }
            | DaemonError::UnsupportedRegistryVersion { .. }
            | DaemonError::InvalidRegistryEntry { .. }
            | DaemonError::InvalidCommandDescriptor { .. }
            | DaemonError::MissingHomeDir => StatusCode::BAD_REQUEST,
            DaemonError::NonLoopbackBind { .. } => StatusCode::FORBIDDEN,
            DaemonError::AlreadyRunning { .. }
            | DaemonError::ChatThreadExists { .. }
            | DaemonError::TooManyActiveExports { .. }
            | DaemonError::TooManyActiveMediaJobs { .. }
            | DaemonError::MediaJobCancelled
            | DaemonError::ProjectInUse { .. }
            | DaemonError::Acp(AcpError::TurnInProgress) => StatusCode::CONFLICT,
            DaemonError::CacheMaskDecodeBusy { .. } => StatusCode::TOO_MANY_REQUESTS,
            DaemonError::Acp(
                AcpError::Protocol { .. }
                | AcpError::RpcError { .. }
                | AcpError::SessionClosed
                | AcpError::AgentExited { .. }
                | AcpError::MockBinaryNotFound
                | AcpError::RandomFailure { .. }
                | AcpError::Io { .. },
            )
            | DaemonError::Media(_)
            | DaemonError::Render(_)
            | DaemonError::MediaToolFailed { .. }
            | DaemonError::StartupTimeout { .. }
            | DaemonError::DaemonBinaryNotFound
            | DaemonError::UnsupportedProtocolVersion { .. }
            | DaemonError::InvalidDiscovery { .. }
            | DaemonError::RandomFailure { .. }
            | DaemonError::HttpStatus { .. }
            | DaemonError::Transport { .. }
            | DaemonError::MirrorApply { .. }
            | DaemonError::Io { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        };

        let mut resp = (
            status,
            Json(ErrorResponse {
                error: self.0.to_string(),
            }),
        )
            .into_response();
        resp.headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{MediaKind, init_project_in_dir, sha256_file};

    #[test]
    fn commit_imported_smart_media_rolls_back_orphan_asset_on_failure_and_preserves_referenced() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (canonical_dir, mut project) = init_project_in_dir(
            &tmp.path().join("rollback-import-proj"),
            "Import Rollback",
            "2026-12-16T08:00:00Z",
        )
        .expect("init project");

        let assets_dir = canonical_dir.join(ASSETS_DIR_NAME);
        fs::create_dir_all(&assets_dir).expect("mkdir assets");

        let existing_file = assets_dir.join("existing.png");
        fs::write(&existing_file, b"existing-asset-bytes").expect("write existing");
        let existing_media = SmartMedia {
            id: "media-dup".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: format!("{ASSETS_DIR_NAME}/existing.png"),
            sha256: sha256_file(&existing_file).expect("existing sha"),
            size_bytes: 20,
            width: 32,
            height: 32,
            duration: None,
        };
        project
            .media
            .insert(existing_media.id.clone(), existing_media.clone());
        zonda_doc::save_project_dir(&canonical_dir, &project).expect("save project");

        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");

        // 1. Newly created orphan file in assets/ must be removed when commit fails (DuplicateId).
        let orphan_file = assets_dir.join("orphan.png");
        fs::write(&orphan_file, b"orphan-asset-bytes").expect("write orphan");
        let conflicting_media = SmartMedia {
            id: "media-dup".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: format!("{ASSETS_DIR_NAME}/orphan.png"),
            sha256: sha256_file(&orphan_file).expect("orphan sha"),
            size_bytes: 18,
            width: 32,
            height: 32,
            duration: None,
        };
        let err = commit_imported_smart_media(
            &canonical_dir,
            &mut engine,
            &conflicting_media,
            Some(&orphan_file),
            "2026-12-16T08:01:00Z".to_string(),
        )
        .expect_err("duplicate media_id commit must fail");
        assert!(matches!(err, DaemonError::Engine(EngineError::DuplicateId { .. })));
        assert!(
            !orphan_file.exists(),
            "newly created orphan asset must be removed on failed commit"
        );
        assert!(
            existing_file.exists(),
            "pre-existing referenced asset must never be deleted on failed commit"
        );

        // 2. Rollback helper must never delete a file that is referenced in persisted zonda.json.
        rollback_imported_asset_file(&canonical_dir, &existing_file);
        assert!(
            existing_file.exists(),
            "referenced asset in persisted zonda.json must stay intact"
        );
    }

    #[test]
    fn active_ws_project_guard_refcounts_subscribers_and_clears_on_drop() {
        let active = Arc::new(std::sync::Mutex::new(BTreeMap::new()));
        let proj = PathBuf::from("/tmp/ws-guard-proj");

        let g1 = ActiveWsProjectGuard::register(Arc::clone(&active), proj.clone());
        let g2 = ActiveWsProjectGuard::register(Arc::clone(&active), proj.clone());
        assert_eq!(active.lock().expect("lock").get(&proj).copied(), Some(2));

        drop(g1);
        assert_eq!(active.lock().expect("lock").get(&proj).copied(), Some(1));

        drop(g2);
        assert!(!active.lock().expect("lock").contains_key(&proj));
    }

    #[tokio::test]
    async fn capture_post_turn_snapshot_creates_no_orphan_when_pre_snapshot_missing_or_unreadable() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let proj_root = tmp.path().join("projects");
        let (canonical_dir, _proj) = init_project_in_dir(
            &proj_root.join("orphan-check"),
            "Orphan Check",
            "2026-12-20T00:00:00Z",
        )
        .expect("init project");

        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
        let base_snap = engine
            .create_auto_snapshot(Some("pre-turn"), "2026-12-20T00:00:01Z".to_string())
            .expect("create base snapshot");
        let initial_count = engine.list_snapshots().expect("list snaps").len();
        drop(engine);

        let (ws_tx, _) = broadcast::channel(16);
        let (shutdown_tx, _) = watch::channel(false);
        let security = SecurityState::new(12345, "test-token");
        let state = AppState {
            pid: std::process::id(),
            default_config_dir: Some(cfg_dir),
            default_projects_dir: Some(proj_root),
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            plugins: Arc::new(Mutex::new(PluginCacheState {
                generation: 0,
                entries: BTreeMap::new(),
            })),
            project_plugin_configs: Arc::new(Mutex::new(BTreeMap::new())),
            offscreen_gpu: Arc::new(Mutex::new(None)),
            skills_state_lock: Arc::new(Mutex::new(())),
            external_mcp_lock: Arc::new(Mutex::new(())),
            registry_lock: Arc::new(Mutex::new(())),
            security: security.clone(),
            active_ws_projects: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            brand_kit_write_lock: Arc::new(Mutex::new(())),
            secrets_write_lock: Arc::new(Mutex::new(())),
            http_policy: HttpEndpointPolicy::default(),
            chats: Arc::new(ChatManager::with_mcp_security(security)),
            exports: Arc::new(ExportJobManager::new()),
            media_jobs: Arc::new(MediaJobManager::new()),
            command_registry: Arc::new(CommandRegistry::with_builtin_commands()),
            ws_tx,
            shutdown_tx,
        };

        // Missing, traversal, nonexistent, and non-advancing pre_turn_snapshot_id must all return
        // None without creating any orphan snapshot in `.zonda/history.db`.
        for pre_id in [
            None,
            Some("../escape"),
            Some("snap-999999"),
            Some(base_snap.snapshot_id.as_str()),
        ] {
            assert!(
                state
                    .capture_post_turn_snapshot(&canonical_dir, "thread-1", "turn-1", pre_id)
                    .await
                    .is_none(),
                "expected None for pre_turn_snapshot_id={pre_id:?}"
            );
        }

        let engine_after = ProjectEngine::open(&canonical_dir).expect("reopen engine");
        assert_eq!(
            engine_after.list_snapshots().expect("list snaps").len(),
            initial_count,
            "failed capture_post_turn_snapshot calls must never leave orphaned snapshots"
        );
    }

    #[tokio::test]
    async fn snapshot_render_frame_reuses_cache_and_turn_diff_rejects_tampered_link() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let rt_dir = tmp.path().join("rt");
        let cfg_dir = tmp.path().join("cfg");
        let proj_root = tmp.path().join("projects");
        let (canonical_dir, mut project) = init_project_in_dir(
            &proj_root.join("cache-and-tamper"),
            "Cache And Tamper",
            "2026-12-20T00:00:00Z",
        )
        .expect("init project");
        project.compositions.insert(
            "comp-1".to_string(),
            zonda_doc::Composition {
                id: "comp-1".to_string(),
                name: "Comp 1".to_string(),
                body: zonda_doc::CompositionKind::Static {
                    pages: vec![zonda_doc::Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 64,
                        background: zonda_doc::ColorRgba::from_u8(30, 60, 90, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-1".to_string(),
            zonda_doc::Deliverable {
                id: "deliv-1".to_string(),
                name: "Poster".to_string(),
                composition_id: "comp-1".to_string(),
                format: zonda_doc::ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        );
        zonda_doc::save_project_dir(&canonical_dir, &project).expect("save project");

        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
        let snap = engine
            .create_auto_snapshot(Some("snap-cache"), "2026-12-20T00:00:01Z".to_string())
            .expect("create snapshot");
        drop(engine);

        let daemon = start_daemon(DaemonConfig {
            runtime_dir: rt_dir,
            config_dir: Some(cfg_dir),
            projects_dir: Some(proj_root),
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        })
        .await
        .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());

        // 1. Repeated snapshot render_frame reuses a single deterministic PNG in `.zonda/cache/qa/`.
        let req = RenderFrameHttpRequest {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-1".to_string(),
            target: zonda_acp::RenderFrameTarget::Page { page_index: 0 },
            show_safe_zones: false,
            snapshot_id: Some(snap.snapshot_id.clone()),
        };
        let first = client.render_frame(&req).await.expect("first snapshot render");
        let second = client
            .render_frame(&req)
            .await
            .expect("second snapshot render");
        assert_eq!(first.output_path, second.output_path);
        assert_eq!(first.sha256, second.sha256);
        let qa_entries: Vec<_> = fs::read_dir(canonical_dir.join(".zonda/cache/qa"))
            .expect("read qa cache dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(
            qa_entries.len(),
            1,
            "repeated snapshot render_frame must not accumulate duplicate QA PNGs"
        );

        // 2. Tampered `.zonda/chats/<id>.json` with invalid snapshot_link is rejected by turn-diff.
        let store = ChatStore::new(&canonical_dir).expect("store");
        let mut thread = zonda_acp::ChatThread::new(
            "thread-tampered".to_string(),
            canonical_dir.to_string_lossy().into_owned(),
            zonda_acp::AgentProfileKind::Mock,
            Some("Tampered".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        thread.turns.push(zonda_acp::ChatTurn {
            turn_id: "turn-1".to_string(),
            turn_index: 1,
            prompt: "edit".to_string(),
            attachments: Vec::new(),
            status: zonda_acp::TurnStatus::Completed,
            stop_reason: Some(zonda_acp::StopReason::EndTurn),
            assistant_text: "ok".to_string(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: Some(TurnSnapshotLink {
                pre_snapshot_id: "snap-000001".to_string(),
                post_snapshot_id: "snap-000002".to_string(),
                pre_revision: 1,
                post_revision: 2,
            }),
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: Some("2026-12-20T00:00:01Z".to_string()),
        });
        let chat_file = store.save_thread(&thread).expect("save valid chat thread");
        thread.turns[0].snapshot_link = Some(TurnSnapshotLink {
            pre_snapshot_id: "../escape".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        });
        fs::write(
            &chat_file,
            serde_json::to_string_pretty(&thread).expect("serialize"),
        )
        .expect("tamper chat file");

        let diff_err = client
            .chat_turn_diff(&canonical_dir, "thread-tampered", "turn-1")
            .await
            .expect_err("turn-diff must reject tampered snapshot_link");
        assert!(
            matches!(diff_err, DaemonError::HttpStatus { status: 400, .. }),
            "expected HTTP 400 on tampered snapshot_link, got {diff_err:?}"
        );

        daemon.shutdown().await.expect("shutdown daemon");
    }

    #[test]
    fn external_mcp_config_dir_rejects_project_directories() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let proj_dir = tmp.path().join("my-project");
        let (canonical_proj, _project) =
            init_project_in_dir(&proj_dir, "Boundary Check", "2026-12-20T00:00:00Z")
                .expect("init project");
        let nested_zonda = canonical_proj.join(".zonda");
        fs::create_dir_all(&nested_zonda).expect("mkdir .zonda");

        assert!(
            ensure_external_mcp_config_dir_not_project(&canonical_proj).is_err(),
            "Project root directory must be rejected as External MCP config_dir"
        );
        assert!(
            ensure_external_mcp_config_dir_not_project(&nested_zonda).is_err(),
            "Directory directly inside a Project folder must be rejected as External MCP config_dir"
        );

        // Depth >= 2 existing and non-existent subdirectories inside a Project folder.
        let deep_existing = canonical_proj.join("assets").join("mcp");
        fs::create_dir_all(&deep_existing).expect("mkdir assets/mcp");
        assert!(
            ensure_external_mcp_config_dir_not_project(&deep_existing).is_err(),
            "Existing depth >= 2 subdirectory inside a Project folder must be rejected"
        );
        let deep_nonexistent = canonical_proj
            .join(".zonda")
            .join("mcp")
            .join("nested-nonexistent");
        assert!(
            ensure_external_mcp_config_dir_not_project(&deep_nonexistent).is_err(),
            "Non-existent depth >= 2 subdirectory inside a Project folder must be rejected"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let sym_assets = tmp.path().join("sym-project-assets");
            symlink(canonical_proj.join("assets"), &sym_assets).expect("symlink assets");
            let through_symlink = sym_assets.join("nonexistent-mcp");
            assert!(
                ensure_external_mcp_config_dir_not_project(&through_symlink).is_err(),
                "Non-existent child under symlink pointing into Project folder must be rejected"
            );
        }

        let user_cfg = tmp.path().join("user-config");
        fs::create_dir_all(&user_cfg).expect("mkdir user-config");
        assert!(
            ensure_external_mcp_config_dir_not_project(&user_cfg).is_ok(),
            "Standalone user config directory must be accepted"
        );
    }
}
