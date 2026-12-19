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
use zonda_acp::{ActiveWorkspaceContext, RenderedSessionContext, SessionContextLimits};
use zonda_doc::{
    ASSETS_DIR_NAME, CompositionKind, DocError, INTERNALS_DIR_NAME, MediaStorage,
    PROJECT_FILE_NAME, ParseLimits, SmartMedia, init_project_in_dir, init_project_in_root,
    inspect_missing_media, load_project_dir, load_project_dir_with_limits, read_bounded_file,
    read_copy_docs, resolve_project_asset_path, resolve_smart_media_path, save_transcript_asset,
    sha256_bytes, validate_asset_file_name, validate_bcp47_language_tag, validate_copy_doc_content,
    validate_copy_doc_path, validate_identifier, validate_label, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_engine::{EngineError, ProjectEngine, UNDO_HISTORY_FILE_NAME};
use zonda_media::{
    ImportOptions, MediaError, RelinkOptions, consolidate_project_media, extract_audio_to_wav,
    relink_missing_media_from_dir, relink_smart_media, smart_media_import,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyClipTransitionOptions, ApplyShaderFilterOptions,
    BUILTIN_WHISPER_TOOL_ID, CaptionLayoutOptions, CopyTemplateInstantiateOptions,
    GlobalSkillsState, MediaToolKind, PluginError, PluginRegistry, ProjectSkillsExt,
    SkillStateScope, build_set_project_skill_enabled_transaction,
    build_transcript_caption_transaction, parse_whisper_output_bytes, read_project_skills_ext,
    validate_skill_id,
};
use zonda_proto::{Command, DEFAULT_MAX_PROTO_JSON_BYTES, DiffOp, Transaction};
use zonda_render::{OffscreenGpu, RenderError};
use zonda_time::Ticks;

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
use crate::mcp::{MCP_ENDPOINT_PATH, handle_mcp};
use crate::media_tool::{allocate_temp_audio_wav_path, run_media_tool_subprocess};
use crate::protocol::{
    ApplyBrandKitRequest, ApplyCaptionStyleRequest, ApplyClipTransitionRequest,
    ApplyPlatformPresetRequest, ApplyShaderFilterRequest, ChatAgentInstallRequest,
    ChatPermissionAnswerRequest, ChatPermissionAnswerResponse,
    ChatAgentStatusRequest, ChatAgentStatusResponse, ChatCancelResponse, ChatCloseResponse,
    ChatPromptRequest, ChatPromptResponse, ChatSetConfigRequest, ChatSetConfigResponse,
    ChatStartRequest, ChatThreadListResponse,
    ChatThreadRefRequest, ChatThreadResponse, ConsolidateMediaRequest, ConsolidateMediaResponse,
    ErrorResponse, EvaluateCopyGuideRequest, EvaluateCopyGuideResponse, ExportCancelResponse,
    ExportJobListResponse, ExportJobRefRequest, ExportJobResponse, ExportStartRequest,
    HealthResponse, ImportMediaRequest, ImportMediaResponse, InstantiateCopyTemplateRequest,
    MediaStatusResponse, PluginReloadRequest,
    PluginsResponse, ProjectDirRequest, ProjectInfoResponse, ProjectNewRequest, ProjectOpenRequest,
    ProjectSnapshot, RelinkMediaRequest, RelinkMediaResponse, ShutdownResponse, SkillToggleRequest,
    SkillToggleResponse, SkillsResponse, SnapshotCreateRequest, SnapshotCreateResponse,
    SnapshotListResponse, SnapshotRestoreRequest, TranscribeMediaRequest, TranscribeMediaResponse,
    TranscriptCutRequest, TranscriptCutResponse, TranscriptDocRequest, TranscriptDocResponse,
    TxDispatchRequest, TxResponse, WsServerMessage,
};
use crate::registry::ProjectRegistry;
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
    fn open(canonical_dir: &Path) -> Result<Self, DaemonError> {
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
    sessions: Arc<Mutex<BTreeMap<PathBuf, Arc<Mutex<ProjectSession>>>>>,
    plugins: PluginCache,
    project_plugin_configs: Arc<Mutex<BTreeMap<PathBuf, PathBuf>>>,
    pub(crate) offscreen_gpu: Arc<Mutex<Option<OffscreenGpu>>>,
    skills_state_lock: Arc<Mutex<()>>,
    pub(crate) chats: Arc<ChatManager>,
    pub(crate) exports: Arc<ExportJobManager>,
    command_registry: Arc<CommandRegistry>,
    pub(crate) ws_tx: broadcast::Sender<WsServerMessage>,
    shutdown_tx: watch::Sender<bool>,
}

impl AppState {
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

    fn resolve_effective_projects_dir(&self, req_override: Option<&str>) -> Result<PathBuf, DaemonError> {
        match req_override {
            Some(raw) => {
                let path = PathBuf::from(raw);
                validate_no_traversal(&path)?;
                Ok(path)
            }
            None => resolve_projects_dir(self.default_projects_dir.clone()),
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
    ) -> Result<PluginRegistry, DaemonError> {
        tokio::task::spawn_blocking(move || {
            PluginRegistry::discover(Some(&cfg_dir), project_dir.as_deref())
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

        Self::discover_plugins_blocking(cfg_dir.to_path_buf(), project_dir.map(Path::to_path_buf))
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
        let discovered =
            Self::discover_plugins_blocking(cfg_dir.to_path_buf(), project_dir.map(Path::to_path_buf))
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
    ) {
        let raw = canonical_dir.to_string_lossy();
        let Ok((canon, session_lock)) = self.get_or_open_session(&raw).await else {
            return;
        };
        let mut session = session_lock.lock().await;
        let _ = self.reload_session_and_notify(&canon, &mut session);
        let label = format!("AI turn {thread_id} ({turn_id}): post-turn");
        let _ = session
            .engine
            .create_auto_snapshot(Some(&label), now_rfc3339());
    }
}

/// Starts a loopback `zondad` instance, failing with [`DaemonError::AlreadyRunning`] if another
/// instance already holds the per-user lock in `config.runtime_dir`.
pub async fn start_daemon(config: DaemonConfig) -> Result<RunningDaemon, DaemonError> {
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
                    && let Ok(registry) = PluginRegistry::discover(Some(&startup_cfg), None)
                {
                    let key_cfg = AppState::normalize_config_cache_key(&startup_cfg);
                    initial_plugins.insert((key_cfg, None), registry);
                }

                let mut chat_manager = ChatManager::with_mcp_security(security.clone());
                if let Ok(agents_dir) = resolve_agents_dir(thread_cfg_dir.clone()) {
                    chat_manager = chat_manager.with_agents_dir(agents_dir);
                }
                let chats = Arc::new(chat_manager);
                let chats_for_shutdown = Arc::clone(&chats);
                let exports = Arc::new(ExportJobManager::new());
                let exports_for_shutdown = Arc::clone(&exports);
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
                    chats,
                    exports,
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
                    .route("/v1/exports/start", post(handle_export_start))
                    .route("/v1/exports/list", post(handle_export_list))
                    .route("/v1/exports/get", post(handle_export_get))
                    .route("/v1/exports/cancel", post(handle_export_cancel))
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
    let cfg_dir = state.resolve_effective_config_dir(query.config_dir.as_deref())?;
    let registry = ProjectRegistry::load(&cfg_dir)?;
    Ok(Json(registry))
}

async fn handle_new_project(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ProjectInfoResponse>, ApiError> {
    let req: ProjectNewRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;

    // Load and validate registry BEFORE touching project files on disk (preserves atomic behavior).
    let mut registry = ProjectRegistry::load(&cfg_dir)?;
    let now = now_rfc3339();

    let (canonical_dir, project) = match req.dir {
        Some(raw_dir) => {
            let target = PathBuf::from(&raw_dir);
            validate_no_traversal(&target)?;
            init_project_in_dir(&target, &req.name, &now)?
        }
        None => {
            let projects_dir =
                state.resolve_effective_projects_dir(req.projects_dir.as_deref())?;
            init_project_in_root(&projects_dir, &req.name, &now)?
        }
    };

    registry.record_opened(&canonical_dir, &project.title, &now);
    let _ = registry.save(&cfg_dir)?;

    // Open session in memory so immediate snapshots/txs work seamlessly.
    let session = ProjectSession::open(&canonical_dir)?;
    let revision = session.engine.revision();
    let mut map = state.sessions.lock().await;
    map.insert(canonical_dir.clone(), Arc::new(Mutex::new(session)));
    drop(map);

    Ok(Json(ProjectInfoResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        title: project.title.clone(),
        revision,
        project,
        missing_media: Vec::new(),
    }))
}

async fn handle_open_project(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ProjectInfoResponse>, ApiError> {
    let req: ProjectOpenRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let mut registry = ProjectRegistry::load(&cfg_dir)?;

    let (canonical_dir, session_lock) = state.get_or_open_session(&req.path).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let project = session.engine.project().clone();
    let revision = session.engine.revision();
    let missing_media = inspect_missing_media(&canonical_dir, &project)?;
    drop(session);

    let now = now_rfc3339();
    registry.record_opened(&canonical_dir, &project.title, &now);
    let _ = registry.save(&cfg_dir)?;

    Ok(Json(ProjectInfoResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        title: project.title.clone(),
        revision,
        project,
        missing_media,
    }))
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

    let (transcript, removed_ranges) = match diff.ops.first() {
        Some(DiffOp::TranscriptCutApplied {
            new_transcript_asset,
            removed_ranges,
            ..
        }) => ((**new_transcript_asset).clone(), removed_ranges.clone()),
        _ => {
            return Err(DaemonError::Transport {
                reason: "transcript cut transaction did not emit TranscriptCutApplied diff"
                    .to_string(),
            }
            .into());
        }
    };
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

pub(crate) fn commit_imported_smart_media(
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

    let project_dir_str = canonical_dir.to_string_lossy().into_owned();
    let _ = state.ws_tx.send(WsServerMessage::Diff {
        project_dir: project_dir_str.clone(),
        base_revision,
        revision,
        diff: diff.clone(),
    });
    drop(session);

    Ok(Json(ImportMediaResponse {
        project_dir: project_dir_str,
        media: imported,
        missing_media,
        base_revision,
        revision,
        diff,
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
    let tx = Transaction::new(label, commands)?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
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
    let cfg_dir = state.resolve_effective_config_dir(query.config_dir.as_deref())?;
    let project_dir = AppState::normalize_optional_project_dir(query.project.as_deref())?;
    let mut registry = state
        .get_or_load_plugins(&cfg_dir, project_dir.as_deref())
        .await?;
    state
        .refresh_project_skill_state(&mut registry, project_dir.as_deref())
        .await;
    Ok(Json(PluginsResponse::from(&registry)))
}

async fn handle_reload_plugins(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<PluginsResponse>, ApiError> {
    let req: PluginReloadRequest = read_bounded_optional_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let project_dir = AppState::normalize_optional_project_dir(req.project_dir.as_deref())?;
    let mut registry = state
        .reload_plugins(&cfg_dir, project_dir.as_deref())
        .await?;
    state
        .refresh_project_skill_state(&mut registry, project_dir.as_deref())
        .await;
    Ok(Json(PluginsResponse::from(&registry)))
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
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;
    let tx = registry
        .build_apply_platform_preset_transaction(&req.preset_id, &req.composition_id)?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff = session.engine.commit(tx, now_rfc3339())?;
    // Post-commit hash refresh is best-effort so a transient read error never suppresses the
    // committed response or diff broadcast (and leaves the session eligible for a later reload).
    let _ = session.refresh_hashes();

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

async fn handle_apply_brand_kit(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyBrandKitRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let tx =
        registry.build_apply_brand_kit_transaction(&req.brand_kit_id, session.engine.project())?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
    // Post-commit hash refresh is best-effort so a transient read error never suppresses the
    // committed response or diff broadcast (and leaves the session eligible for a later reload).
    let _ = session.refresh_hashes();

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

async fn handle_apply_caption_style(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyCaptionStyleRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyCaptionStyleOptions {
        composition_id: req.composition_id,
        track_id: req.track_id,
        clip_ids: req.clip_ids,
    };
    let tx = registry.build_apply_caption_style_transaction(
        &req.preset_id,
        session.engine.project(),
        &options,
    )?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
    let _ = session.refresh_hashes();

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

async fn handle_apply_shader_filter(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyShaderFilterRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyShaderFilterOptions {
        target: req.target,
        binding_id: req.binding_id,
        params: req.params,
    };
    let tx = registry.build_apply_shader_filter_transaction(
        &req.shader_id,
        session.engine.project(),
        &options,
    )?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
    let _ = session.refresh_hashes();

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

async fn handle_apply_clip_transition(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: ApplyClipTransitionRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyClipTransitionOptions {
        composition_id: req.composition_id,
        from_track_id: req.from_track_id,
        from_clip_id: req.from_clip_id,
        to_track_id: req.to_track_id,
        to_clip_id: req.to_clip_id,
        transition_id: req.transition_id,
        params: req.params,
    };
    let tx = registry.build_apply_clip_transition_transaction(
        &req.shader_id,
        session.engine.project(),
        &options,
    )?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
    let _ = session.refresh_hashes();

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

async fn handle_instantiate_copy_template(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TxResponse>, ApiError> {
    let req: InstantiateCopyTemplateRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = CopyTemplateInstantiateOptions {
        deliverable_id: req.deliverable_id,
        copy_doc_id: req.copy_doc_id,
        title: req.title,
        path: req.path,
        language: req.language,
        overwrite_existing: req.overwrite_existing,
        occupied_paths: session.engine.copy_docs().keys().cloned().collect(),
    };

    let tx = registry.build_instantiate_copy_template_transaction(
        &req.template_id,
        session.engine.project(),
        &options,
    )?;
    let diff = session.engine.commit(tx, now_rfc3339())?;
    // Post-commit hash refresh is best-effort so a transient read error never suppresses the
    // committed response or diff broadcast (and leaves the session eligible for a later reload).
    let _ = session.refresh_hashes();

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

async fn handle_evaluate_copy_guide(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<EvaluateCopyGuideResponse>, ApiError> {
    let req: EvaluateCopyGuideRequest = read_bounded_body_json(body).await?;
    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;

    let has_content = req.content.is_some();
    let has_path = req.copy_doc_path.is_some();
    let has_deliverable = req.deliverable_id.is_some();
    let has_copy_doc_id = req.copy_doc_id.is_some();

    if has_deliverable != has_copy_doc_id {
        return Err(DaemonError::InvalidCopyGuideRequest {
            reason: "deliverable_id and copy_doc_id must be provided together",
        }
        .into());
    }
    let has_doc_ref = has_deliverable && has_copy_doc_id;
    let source_count = usize::from(has_content) + usize::from(has_path) + usize::from(has_doc_ref);
    if source_count != 1 {
        return Err(DaemonError::InvalidCopyGuideRequest {
            reason: "provide exactly one of content, copy_doc_path, or (deliverable_id + copy_doc_id)",
        }
        .into());
    }

    let (canonical_project_dir, resolved_copy_doc_path, content) =
        if let Some(raw_content) = req.content {
            validate_copy_doc_content(&raw_content)?;
            let project_dir = AppState::normalize_optional_project_dir(req.project_dir.as_deref())?;
            (project_dir, None, raw_content)
        } else if let Some(raw_path) = req.copy_doc_path {
            let raw_project_dir = req.project_dir.as_deref().ok_or(
                DaemonError::InvalidCopyGuideRequest {
                    reason: "project_dir is required when evaluating a Copy Doc by copy_doc_path",
                },
            )?;
            let normalized_path = validate_copy_doc_path(&raw_path)?;
            let (canonical_dir, session_lock) = state.get_or_open_session(raw_project_dir).await?;
            let mut session = session_lock.lock().await;
            state.reload_session_and_notify(&canonical_dir, &mut session)?;
            let text = session
                .engine
                .copy_docs()
                .get(&normalized_path)
                .cloned()
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: normalized_path.clone(),
                })?;
            drop(session);
            (Some(canonical_dir), Some(normalized_path), text)
        } else {
            let raw_project_dir = req.project_dir.as_deref().ok_or(
                DaemonError::InvalidCopyGuideRequest {
                    reason: "project_dir is required when evaluating a Copy Doc by deliverable_id and copy_doc_id",
                },
            )?;
            let deliverable_id = req.deliverable_id.as_deref().ok_or(
                DaemonError::InvalidCopyGuideRequest {
                    reason: "deliverable_id is required",
                },
            )?;
            let copy_doc_id = req.copy_doc_id.as_deref().ok_or(
                DaemonError::InvalidCopyGuideRequest {
                    reason: "copy_doc_id is required",
                },
            )?;
            validate_identifier(deliverable_id, "deliverable_id")?;
            validate_identifier(copy_doc_id, "copy_doc_id")?;

            let (canonical_dir, session_lock) = state.get_or_open_session(raw_project_dir).await?;
            let mut session = session_lock.lock().await;
            state.reload_session_and_notify(&canonical_dir, &mut session)?;
            let deliverable = session
                .engine
                .project()
                .deliverables
                .get(deliverable_id)
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: format!("{deliverable_id}/{copy_doc_id}"),
                })?;
            let copy_doc = deliverable
                .copy_docs
                .iter()
                .find(|doc| doc.id == copy_doc_id)
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: format!("{deliverable_id}/{copy_doc_id}"),
                })?;
            let path = copy_doc.path.clone();
            let text = session
                .engine
                .copy_docs()
                .get(&path)
                .cloned()
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: path.clone(),
                })?;
            drop(session);
            (Some(canonical_dir), Some(path), text)
        };

    let registry = state
        .get_or_load_plugins(&cfg_dir, canonical_project_dir.as_deref())
        .await?;

    let evaluations = match req.platform_id.as_deref() {
        Some(platform_id) => {
            validate_identifier(platform_id, "platform_id")?;
            vec![registry.evaluate_copy_guide(platform_id, &content)?]
        }
        None => registry.evaluate_all_copy_guides(&content)?,
    };

    Ok(Json(EvaluateCopyGuideResponse {
        project_dir: canonical_project_dir.map(|p| p.to_string_lossy().into_owned()),
        copy_doc_path: resolved_copy_doc_path,
        evaluations,
    }))
}

async fn handle_transcribe_media(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<TranscribeMediaResponse>, ApiError> {
    let req: TranscribeMediaRequest = read_bounded_body_json(body).await?;

    validate_identifier(&req.composition_id, "composition_id")?;
    validate_bcp47_language_tag(&req.language)?;

    let model_path: Option<PathBuf> = match &req.model_path {
        Some(raw) => {
            let path = PathBuf::from(raw);
            validate_no_traversal(&path)?;
            Some(path)
        }
        None => None,
    };

    if req.media_id.is_none() && req.source_path.is_none() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "either media_id or source_path must be provided",
        }
        .into());
    }
    if req.media_id.is_some() && req.source_path.is_some() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "provide either media_id or source_path, not both",
        }
        .into());
    }
    if let Some(media_id) = &req.media_id {
        validate_identifier(media_id, "media_id")?;
    }

    let cfg_dir = state.resolve_effective_config_dir(req.config_dir.as_deref())?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;

    let tool_id = req
        .tool_id
        .as_deref()
        .unwrap_or(BUILTIN_WHISPER_TOOL_ID);
    validate_identifier(tool_id, "tool_id")?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;
    let resolved_tool =
        registry
            .media_tool(tool_id)
            .cloned()
            .ok_or_else(|| PluginError::ToolNotFound {
                tool_id: tool_id.to_string(),
            })?;
    match resolved_tool.tool.kind {
        MediaToolKind::Transcribe => {}
    }

    let transcript_id = match &req.transcript_id {
        Some(explicit) => {
            validate_identifier(explicit, "transcript_id")?;
            explicit.clone()
        }
        None => generate_default_transcript_id(&req.language),
    };
    let track_id = match &req.track_id {
        Some(explicit) => {
            validate_identifier(explicit, "track_id")?;
            explicit.clone()
        }
        None => format!("captions-{transcript_id}"),
    };
    let track_name = match &req.track_name {
        Some(explicit) => {
            validate_label(explicit, "track_name")?;
            explicit.clone()
        }
        None => format!("Captions ({})", req.language),
    };

    // Short-locked pre-flight: verify timed composition, target IDs, and read-only source media path.
    let source_media_path: PathBuf = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let project = session.engine.project();

        let comp =
            project
                .compositions
                .get(&req.composition_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "composition",
                    id: req.composition_id.clone(),
                })?;
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { .. } => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "transcription requires a timed composition",
                }
                .into());
            }
        };

        if project.transcripts.contains_key(&transcript_id) {
            return Err(EngineError::DuplicateId {
                kind: "transcript",
                id: transcript_id,
            }
            .into());
        }
        if timeline.tracks.iter().any(|t| t.id == track_id) {
            return Err(EngineError::DuplicateId {
                kind: "track",
                id: track_id,
            }
            .into());
        }

        if let Some(media_id) = &req.media_id {
            let media = project
                .media
                .get(media_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "smart_media",
                    id: media_id.clone(),
                })?;
            resolve_smart_media_path(&canonical_dir, media)?
        } else if let Some(raw_source) = &req.source_path {
            let path = PathBuf::from(raw_source);
            validate_no_traversal(&path)?;
            let sym_meta = fs::symlink_metadata(&path).map_err(|source| DaemonError::Io {
                path: path.clone(),
                source,
            })?;
            if sym_meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal { path }).into());
            }
            if !sym_meta.is_file() {
                return Err(DaemonError::NotAFile { path }.into());
            }
            fs::canonicalize(&path).map_err(|source| DaemonError::Io { path, source })?
        } else {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "either media_id or source_path must be provided",
            }
            .into());
        }
    };

    // Extract read-only 16kHz mono PCM16 WAV into `<project>/.zonda/cache/audio/` (RAII cleaned up).
    let temp_wav = allocate_temp_audio_wav_path(&canonical_dir, &source_media_path)?;
    let extract_src = source_media_path.clone();
    let extract_dst = temp_wav.path().to_path_buf();
    let _extract_report =
        tokio::task::spawn_blocking(move || extract_audio_to_wav(&extract_src, &extract_dst))
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("audio extraction task failed: {err}"),
            })?
            .map_err(DaemonError::Media)?;

    // Execute external Whisper binary directly via OS argv (no shell), bounded timeout & stdout.
    let stdout_bytes = run_media_tool_subprocess(
        &resolved_tool.tool,
        temp_wav.path(),
        &req.language,
        model_path.as_deref(),
    )
    .await?;
    drop(temp_wav);

    // Parse bounded JSON output into exact `zonda-time` ticks.
    let transcript_doc = parse_whisper_output_bytes(
        &stdout_bytes,
        resolved_tool.tool.max_output_bytes,
        &req.language,
        &transcript_id,
        req.media_id.as_deref(),
    )?;
    let clip_count = transcript_doc.words.len();

    // Commit atomically inside the project session lock; roll back new transcript file on failure.
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let (canvas_width, canvas_height, timeline_duration) = {
        let project = session.engine.project();
        let comp =
            project
                .compositions
                .get(&req.composition_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "composition",
                    id: req.composition_id.clone(),
                })?;
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { .. } => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "transcription requires a timed composition",
                }
                .into());
            }
        };
        if project.transcripts.contains_key(&transcript_id) {
            return Err(EngineError::DuplicateId {
                kind: "transcript",
                id: transcript_id,
            }
            .into());
        }
        if timeline.tracks.iter().any(|t| t.id == track_id) {
            return Err(EngineError::DuplicateId {
                kind: "track",
                id: track_id,
            }
            .into());
        }
        (timeline.width, timeline.height, timeline.duration)
    };

    if transcript_doc.duration() > timeline_duration {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "transcript word timestamps exceed composition timeline duration",
        }
        .into());
    }

    let expected_rel_path = format!("assets/transcripts/{transcript_id}.json");
    let existed_before = resolve_project_asset_path(&canonical_dir, &expected_rel_path).is_ok();
    let transcript_asset = save_transcript_asset(&canonical_dir, &transcript_doc, None)?;

    let layout = CaptionLayoutOptions {
        track_id: track_id.clone(),
        track_name,
        clip_id_prefix: format!("cap-{transcript_id}"),
        canvas_width,
        canvas_height,
        timeline_offset: Ticks::ZERO,
    };
    let tx_result = build_transcript_caption_transaction(
        &req.composition_id,
        &transcript_asset,
        &transcript_doc,
        &layout,
    );
    let tx = match tx_result {
        Ok(tx) => tx,
        Err(err) => {
            if !existed_before
                && let Ok(saved_path) =
                    resolve_project_asset_path(&canonical_dir, &transcript_asset.asset_path)
            {
                let _ = fs::remove_file(saved_path);
            }
            return Err(err.into());
        }
    };

    let diff = match session.engine.commit(tx, now_rfc3339()) {
        Ok(diff) => diff,
        Err(err) => {
            if !existed_before
                && let Ok(saved_path) =
                    resolve_project_asset_path(&canonical_dir, &transcript_asset.asset_path)
            {
                let _ = fs::remove_file(saved_path);
            }
            return Err(err.into());
        }
    };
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

    Ok(Json(TranscribeMediaResponse {
        project_dir: project_dir_str,
        transcript: transcript_asset,
        track_id,
        clip_count,
        base_revision,
        revision,
        diff,
    }))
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
    let post_turn_hook: PostTurnSnapshotCallback = Arc::new(move |proj_dir, thread_id, turn_id| {
        let st = hook_state.clone();
        Box::pin(async move {
            st.capture_post_turn_snapshot(&proj_dir, &thread_id, &turn_id)
                .await;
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
    let resp = state
        .chats
        .set_config(&canonical_dir, &req, state.ws_tx.clone())
        .await?;
    Ok(Json(resp))
}

async fn handle_chat_cancel(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatCancelResponse>, ApiError> {
    let req: ChatThreadRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.cancel_turn(&canonical_dir, &req.thread_id).await?;
    Ok(Json(resp))
}

async fn handle_chat_close(
    State(state): State<AppState>,
    body: Body,
) -> Result<Json<ChatCloseResponse>, ApiError> {
    let req: ChatThreadRefRequest = read_bounded_body_json(body).await?;
    let (canonical_dir, _) = state.get_or_open_session(&req.project_dir).await?;
    let resp = state.chats.close_thread(&canonical_dir, &req.thread_id).await?;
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
    let resp = state.chats.answer_permission(&canonical_dir, &req).await?;
    Ok(Json(resp))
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

async fn run_ws_connection(
    mut socket: WebSocket,
    state: AppState,
    filter_project: Option<String>,
    mut rx: broadcast::Receiver<WsServerMessage>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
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
                            (Some(_), WsServerMessage::Hello { .. }) => true,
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
            | DaemonError::Media(
                MediaError::MediaNotFound { .. }
                | MediaError::MissingSource { .. }
                | MediaError::RelinkCandidateNotFound { .. },
            )
            | DaemonError::Engine(EngineError::SnapshotNotFound { .. })
            | DaemonError::Acp(
                AcpError::ThreadNotFound { .. }
                | AcpError::HostNotFound { .. }
                | AcpError::UnknownPermissionRequest { .. },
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
            | DaemonError::InvalidCopyGuideRequest { .. }
            | DaemonError::InvalidMediaRequest { .. }
            | DaemonError::Acp(
                AcpError::InvalidProfile { .. }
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
            | DaemonError::Acp(AcpError::TurnInProgress) => StatusCode::CONFLICT,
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
    use zonda_doc::{MediaKind, sha256_file};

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
}
