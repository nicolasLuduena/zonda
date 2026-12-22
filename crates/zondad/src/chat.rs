use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zonda_acp::{
    AGENT_INSTALL_TIMEOUT, AcpError, AcpSession, AgentEvent, AgentInstallError, AgentProfile,
    AgentProfileKind, AttachmentSourceKind, ChatAttachmentRecord, ChatStore, ChatThread,
    ChatThreadPreferences, ChatTurn, DEFAULT_MAX_ACP_MESSAGE_BYTES, DEFAULT_MAX_CHAT_FILE_BYTES,
    ExternalMcpRegistry, FallbackPermissionPolicy, MAX_ATTACHMENTS_PER_PROMPT, McpServerConfig,
    PermissionDecision, PermissionOptionKind, PermissionRequest, PromptContentBlock,
    REDACTED_VALUE, RenderedSessionContext, SecretRefKind, SessionConfigCategory,
    SessionConfigState, StopReason, ToolCallRecord, TurnDiffSummary, TurnItem,
    TurnSnapshotContext, TurnSnapshotLink, TurnStatus, build_zonda_mcp_server_config,
    encode_attachment_from_path, encode_text_attachment, estimate_file_attachment_wire_bytes,
    estimate_text_attachment_wire_bytes, generate_thread_id, install_managed_agent,
    load_optional_user_secret_store, managed_agent_package, path_to_file_uri, validate_thread_id,
};
use zonda_doc::{
    Project, load_project_dir, read_copy_docs, resolve_copy_doc_path, resolve_smart_media_path,
    validate_copy_doc_content, validate_copy_doc_path, validate_no_traversal,
};
use zonda_media::MediaError;

use crate::error::DaemonError;
use crate::live_turn::{
    EndedTurn, LiveTurn, LiveTurnSlot, TurnEnd, TurnStream, UnsavedTurn, end_abandoned_turns,
};
use crate::mcp::MCP_ENDPOINT_PATH;
use crate::protocol::{
    ChatAgentInstallRequest, ChatAgentState, ChatAgentStatusRequest, ChatAgentStatusResponse,
    ChatAttachmentInput, ChatCancelResponse, ChatCloseResponse, ChatPermissionAnswerRequest,
    ChatPermissionAnswerResponse, ChatPromptRequest, ChatPromptResponse, ChatSetConfigRequest,
    ChatSetConfigResponse, ChatStartRequest, ChatThreadListResponse, ChatThreadResponse,
    WsServerMessage,
};
use crate::security::{McpSessionToken, SecurityState};
use crate::time::now_rfc3339;

const CLOSE_TASK_GRACE: Duration = Duration::from_secs(2);

/// How long the chat file may trail a running turn: what is streamed in that time is lost if the
/// daemon is killed. Every save writes the whole chat, so a long one waits longer and saving
/// never writes more than [`PROGRESS_BYTES_PER_SEC`]; at the 4 MiB limit that is 4 seconds.
const PROGRESS_SAVE_PAUSE: Duration = Duration::from_millis(500);
const PROGRESS_BYTES_PER_SEC: u64 = 1024 * 1024;
/// Room a running turn leaves in its chat file for how it ends.
const TURN_END_BYTES: usize = 1024;

/// Async callback invoked by [`ChatManager`] upon completion of a mutating AI turn to capture
/// the automatic post-turn `.zonda/history.db` Time Travel Snapshot and compute its structured
/// [`TurnSnapshotLink`] and [`TurnDiffSummary`].
pub(crate) type PostTurnSnapshotCallback = Arc<
    dyn Fn(
            PathBuf,
            String,
            String,
            Option<String>,
        ) -> Pin<Box<dyn Future<Output = Option<(TurnSnapshotLink, TurnDiffSummary)>> + Send>>
        + Send
        + Sync,
>;

/// Resolved attachment source ready to be capability-gated and encoded into ACP prompt blocks.
/// Base64 payloads are only formed in memory when encoding and are never persisted.
pub(crate) enum ResolvedChatAttachment {
    File {
        path: PathBuf,
        source_kind: AttachmentSourceKind,
        asset_id: Option<String>,
        doc_id: Option<String>,
        display_path: Option<String>,
    },
    Text {
        name: String,
        uri: String,
        mime_type: String,
        text: String,
        source_kind: AttachmentSourceKind,
        doc_id: Option<String>,
        display_path: Option<String>,
    },
}

struct TurnMutationState {
    turn_id: String,
    pre_turn_snapshot_id: Option<String>,
    mutation_count: u64,
}

struct InFlightTurn {
    turn_id: String,
    session: Arc<AcpSession>,
    task: JoinHandle<()>,
}

struct ActiveThreadRuntime {
    turn_start_lock: Mutex<()>,
    profile: Mutex<Option<AgentProfile>>,
    acp: StdMutex<Option<Arc<AcpSession>>>,
    /// Lets the agent in `acp`, or the one being started, use Zonda's tools.
    mcp_token: StdMutex<Option<McpSessionToken>>,
    last_external_mcp_configs: Mutex<Option<Vec<McpServerConfig>>>,
    active_external_mcp_secrets: Mutex<Vec<String>>,
    in_flight: Mutex<Option<InFlightTurn>>,
    turn_mutation: Mutex<Option<TurnMutationState>>,
    /// Held to read or write the chat file. Whoever holds it sees file and running turn agree:
    /// `live_turn` is set and ended only while holding it. [`AbandonedTurnGuard`] alone does not,
    /// because it saves nothing.
    store_lock: Arc<Mutex<()>>,
    live_turn: LiveTurnSlot,
    /// A turn that ended but could not be written to the chat file. Reads get it from here, and
    /// each of them tries to write it again.
    unsaved_turn: Mutex<Option<UnsavedTurn>>,
    /// Set for good when the chat is closed: the runtime starts nothing any more, and the chat's
    /// next use gets a new one.
    is_closing: AtomicBool,
    /// Held while the runtime is torn down, so that whoever closes the chat as well waits.
    teardown_lock: Mutex<()>,
}

impl ActiveThreadRuntime {
    fn new(profile: Option<AgentProfile>) -> Self {
        Self {
            turn_start_lock: Mutex::new(()),
            profile: Mutex::new(profile),
            acp: StdMutex::new(None),
            mcp_token: StdMutex::new(None),
            last_external_mcp_configs: Mutex::new(None),
            active_external_mcp_secrets: Mutex::new(Vec::new()),
            in_flight: Mutex::new(None),
            turn_mutation: Mutex::new(None),
            store_lock: Arc::default(),
            live_turn: LiveTurnSlot::default(),
            unsaved_turn: Mutex::new(None),
            is_closing: AtomicBool::new(false),
            teardown_lock: Mutex::new(()),
        }
    }

    fn acp(&self) -> StdMutexGuard<'_, Option<Arc<AcpSession>>> {
        self.acp.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_mcp_token(&self, token: Option<McpSessionToken>) {
        *self
            .mcp_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = token;
    }

    /// Forgets the agent session and what belongs to it. The caller shuts it down.
    async fn take_session(&self) -> Option<Arc<AcpSession>> {
        let session = self.acp().take();
        self.set_mcp_token(None);
        *self.last_external_mcp_configs.lock().await = None;
        self.active_external_mcp_secrets.lock().await.clear();
        session
    }

    fn ensure_open(&self) -> Result<(), DaemonError> {
        if self.is_closing.load(Ordering::SeqCst) {
            return Err(DaemonError::Acp(AcpError::SessionClosed));
        }
        Ok(())
    }
}

/// Forgets the running turn when the task that starts or drives it goes away without ending it
/// (the client hung up on a slow start, or a panic). The next read then finds a turn nobody runs
/// and ends it. The agent goes as well: it may have the prompt, or half of it.
struct AbandonedTurnGuard {
    runtime: Arc<ActiveThreadRuntime>,
    turn_id: String,
}

impl Drop for AbandonedTurnGuard {
    fn drop(&mut self) {
        if self.runtime.live_turn.take(&self.turn_id).is_none() {
            return;
        }
        drop(self.runtime.acp().take());
        self.runtime.set_mcp_token(None);
        if let Ok(mut mutation) = self.runtime.turn_mutation.try_lock()
            && mutation
                .as_ref()
                .is_some_and(|m| m.turn_id == self.turn_id)
        {
            *mutation = None;
        }
    }
}

/// Manages active per-thread ACP subprocess sessions, streaming WS broadcasts, cancellation,
/// per-session MCP bearer tokens, per-turn snapshot tracking, and `.zonda/chats/` persistence
/// across projects inside `zondad`.
#[derive(Default)]
pub struct ChatManager {
    threads: Mutex<BTreeMap<(PathBuf, String), Arc<ActiveThreadRuntime>>>,
    /// Per-project gate serializing `send_prompt` startup arming against `POST /v1/chats/undo-turn`
    /// so an active-turn check + snapshot restore cannot race a concurrently starting prompt.
    project_turn_gates: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
    mcp_security: Option<SecurityState>,
    /// User-scoped config directory (`~/.config/zonda/`) holding `external-mcp.json`.
    config_dir: Option<PathBuf>,
    /// Where Zonda installs agents; `None` means it neither installs nor looks for its own.
    agents_dir: Option<PathBuf>,
    /// Overrides the `npm` found on `PATH` when installing an agent.
    npm_program: Option<PathBuf>,
    /// One install at a time: two would race for the same folders.
    install_lock: Mutex<()>,
}

impl ChatManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_mcp_security(security: SecurityState) -> Self {
        Self {
            mcp_security: Some(security),
            ..Self::default()
        }
    }

    /// Sets the user-scoped config directory used to load External MCP Servers for ACP `session/new`.
    pub fn with_config_dir(mut self, config_dir: PathBuf) -> Self {
        self.config_dir = Some(config_dir);
        self
    }

    /// Shuts down cached idle ACP sessions (without interrupting active turns) so updated
    /// External MCP Server configurations apply cleanly on the next prompt.
    pub async fn invalidate_idle_sessions(&self) {
        let runtimes: Vec<Arc<ActiveThreadRuntime>> = {
            let map = self.threads.lock().await;
            map.values().cloned().collect()
        };
        for runtime in runtimes {
            let Ok(_start_guard) = runtime.turn_start_lock.try_lock() else {
                continue;
            };
            if has_active_turn(&runtime).await {
                continue;
            }
            if let Some(session) = runtime.take_session().await {
                let _ = session.shutdown().await;
            }
        }
    }

    /// Sets the folder Zonda installs agents into and launches its own installs from.
    pub fn with_agents_dir(mut self, agents_dir: PathBuf) -> Self {
        self.agents_dir = Some(agents_dir);
        self
    }

    /// Installs agents with `npm_program` instead of the `npm` found on `PATH`.
    pub fn with_npm_program(mut self, npm_program: PathBuf) -> Self {
        self.npm_program = Some(npm_program);
        self
    }

    /// Returns the active AI turn correlation context for `(canonical_project, thread_id)`, if any.
    pub(crate) async fn active_turn_context(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Option<TurnSnapshotContext> {
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        let runtime = {
            let map = self.threads.lock().await;
            map.get(&key).cloned()
        }?;
        let guard = runtime.turn_mutation.lock().await;
        guard.as_ref().map(|m| TurnSnapshotContext {
            thread_id: thread_id.to_string(),
            turn_id: m.turn_id.clone(),
        })
    }

    /// Returns the automatic pre-turn snapshot label if `ctx` represents the first mutation of an
    /// active AI turn; returns `None` once the pre-turn snapshot has already been captured.
    pub(crate) async fn pre_turn_snapshot_label_if_needed(
        &self,
        canonical_project: &Path,
        ctx: &TurnSnapshotContext,
    ) -> Option<String> {
        let key = (canonical_project.to_path_buf(), ctx.thread_id.clone());
        let runtime = {
            let map = self.threads.lock().await;
            map.get(&key).cloned()
        }?;
        let guard = runtime.turn_mutation.lock().await;
        let state = guard.as_ref()?;
        if state.turn_id == ctx.turn_id && state.pre_turn_snapshot_id.is_none() {
            Some(format!(
                "AI turn {} ({}): pre-turn",
                ctx.thread_id, ctx.turn_id
            ))
        } else {
            None
        }
    }

    /// Records a committed mutation during an active AI turn (along with any pre-turn snapshot ID).
    pub(crate) async fn record_turn_mutation(
        &self,
        canonical_project: &Path,
        ctx: &TurnSnapshotContext,
        pre_turn_snapshot_id: Option<String>,
    ) {
        let key = (canonical_project.to_path_buf(), ctx.thread_id.clone());
        let runtime_opt = {
            let map = self.threads.lock().await;
            map.get(&key).cloned()
        };
        if let Some(runtime) = runtime_opt {
            let mut guard = runtime.turn_mutation.lock().await;
            if let Some(state) = guard.as_mut()
                && state.turn_id == ctx.turn_id
            {
                if state.pre_turn_snapshot_id.is_none() && pre_turn_snapshot_id.is_some() {
                    state.pre_turn_snapshot_id = pre_turn_snapshot_id;
                }
                state.mutation_count = state.mutation_count.saturating_add(1);
            }
        }
    }

    /// Returns the per-project mutex used to serialize prompt turn-start arming against
    /// `POST /v1/chats/undo-turn`. Lock ordering invariant:
    /// `turn_start_lock` -> `project_turn_gate` -> `session_lock` -> leaf locks.
    pub(crate) async fn project_turn_gate(&self, canonical_project: &Path) -> Arc<Mutex<()>> {
        let mut gates = self.project_turn_gates.lock().await;
        if let Some(existing) = gates.get(canonical_project) {
            return Arc::clone(existing);
        }
        let gate = Arc::new(Mutex::new(()));
        gates.insert(canonical_project.to_path_buf(), Arc::clone(&gate));
        gate
    }

    async fn get_or_insert_runtime(
        &self,
        canonical_project: &Path,
        thread_id: &str,
        initial_profile: Option<AgentProfile>,
    ) -> Arc<ActiveThreadRuntime> {
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        let mut map = self.threads.lock().await;
        if let Some(existing) = map.get(&key) {
            return Arc::clone(existing);
        }
        let runtime = Arc::new(ActiveThreadRuntime::new(initial_profile));
        map.insert(key, Arc::clone(&runtime));
        runtime
    }

    /// Reports whether `kind` can be reached from `canonical_project` by launching it and
    /// completing the `initialize` and `session/new` handshake, then shutting it down again.
    ///
    /// This is the same path a prompt takes, minus the Zonda MCP server, so `Ready` means a
    /// prompt would get as far as the agent. It never fails: every problem is a reported state.
    pub async fn agent_status(
        &self,
        canonical_project: &Path,
        req: &ChatAgentStatusRequest,
    ) -> ChatAgentStatusResponse {
        let kind = req.profile;
        let project_dir = canonical_project.to_string_lossy().into_owned();
        let report = |state, program: String, detail: Option<String>| ChatAgentStatusResponse {
            project_dir: project_dir.clone(),
            profile: kind,
            state,
            program,
            package: None,
            agent_name: None,
            agent_version: None,
            detail,
            session_config: None,
            prompt_capabilities: None,
        };

        // Zonda can install the agent only when it is the one choosing the program.
        let installable = match (&req.program, &self.agents_dir) {
            (None, Some(_)) => managed_agent_package(kind).map(|package| package.spec()),
            _ => None,
        };
        let missing = |program: String| ChatAgentStatusResponse {
            package: installable.clone(),
            ..report(ChatAgentState::NotInstalled, program, None)
        };

        let profile = match resolve_profile(
            kind,
            req.program.as_deref(),
            req.args.as_ref(),
            self.agents_dir.as_deref(),
        ) {
            Ok(profile) => profile,
            Err(DaemonError::Acp(AcpError::MockBinaryNotFound)) => {
                return report(
                    ChatAgentState::NotInstalled,
                    "zonda-mock-acp".to_string(),
                    None,
                );
            }
            Err(err) => {
                return report(
                    ChatAgentState::Failed,
                    kind.to_string(),
                    Some(err.to_string()),
                );
            }
        };
        let program = profile.program.to_string_lossy().into_owned();
        if profile.locate_program().is_none() {
            return missing(program);
        }

        match AcpSession::spawn(&profile, canonical_project, Vec::new()).await {
            Ok(session) => {
                let init = session.initialize_result().clone();
                let session_config = session.session_config().await;
                let prompt_capabilities = init.prompt_capabilities;
                let _ = session.close().await;
                ChatAgentStatusResponse {
                    agent_name: init.agent_name,
                    agent_version: init.agent_version,
                    session_config: Some(session_config),
                    prompt_capabilities: Some(prompt_capabilities),
                    ..report(ChatAgentState::Ready, program, None)
                }
            }
            Err(AcpError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                missing(program)
            }
            Err(err) => report(ChatAgentState::Failed, program, Some(err.to_string())),
        }
    }

    /// Installs the pinned release of `req.profile` into Zonda's own folder, then reports
    /// whether the agent can be reached, exactly as [`Self::agent_status`] would.
    ///
    /// Like `agent_status` it never fails: a missing npm and a failed install are states.
    pub async fn install_agent(
        &self,
        canonical_project: &Path,
        req: &ChatAgentInstallRequest,
    ) -> ChatAgentStatusResponse {
        let kind = req.profile;
        let package = managed_agent_package(kind);
        let problem = |state, detail: Option<String>| ChatAgentStatusResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            profile: kind,
            state,
            program: package.map_or_else(|| kind.to_string(), |p| p.bin.to_string()),
            package: package.map(|p| p.spec()),
            agent_name: None,
            agent_version: None,
            detail,
            session_config: None,
            prompt_capabilities: None,
        };
        let Some(agents_dir) = self.agents_dir.as_deref() else {
            return problem(
                ChatAgentState::InstallFailed,
                Some("this Zonda has no folder to install agents into".to_string()),
            );
        };

        let installed = {
            let _one_at_a_time = self.install_lock.lock().await;
            install_managed_agent(
                agents_dir,
                kind,
                self.npm_program.as_deref(),
                AGENT_INSTALL_TIMEOUT,
            )
            .await
        };
        match installed {
            Ok(_) => {
                let status_req = ChatAgentStatusRequest {
                    project_dir: req.project_dir.clone(),
                    profile: kind,
                    program: None,
                    args: None,
                };
                self.agent_status(canonical_project, &status_req).await
            }
            Err(AgentInstallError::NpmNotFound) => problem(ChatAgentState::NpmMissing, None),
            Err(err) => problem(ChatAgentState::InstallFailed, Some(err.to_string())),
        }
    }

    pub async fn start_thread(
        &self,
        canonical_project: &Path,
        req: &ChatStartRequest,
    ) -> Result<ChatThreadResponse, DaemonError> {
        let store = ChatStore::new(canonical_project)?;
        let thread_id = match &req.thread_id {
            Some(explicit) => {
                validate_thread_id(explicit)?;
                let target = store.thread_path(explicit)?;
                if target.exists() {
                    return Err(DaemonError::ChatThreadExists {
                        thread_id: explicit.clone(),
                    });
                }
                explicit.clone()
            }
            None => generate_thread_id()?,
        };

        let profile = resolve_profile(
            req.profile,
            req.program.as_deref(),
            req.args.as_ref(),
            self.agents_dir.as_deref(),
        )?;

        let project_str = canonical_project.to_string_lossy().into_owned();
        let thread = ChatThread::new(
            thread_id.clone(),
            project_str.clone(),
            req.profile,
            req.title.clone(),
            now_rfc3339(),
        )?;
        let _ = store.save_thread(&thread)?;

        let runtime = self
            .get_or_insert_runtime(canonical_project, &thread_id, Some(profile.clone()))
            .await;
        {
            let mut guard = runtime.profile.lock().await;
            *guard = Some(profile);
        }

        Ok(ChatThreadResponse {
            project_dir: project_str,
            thread,
            live_sequence: None,
        })
    }

    pub async fn list_threads(
        &self,
        canonical_project: &Path,
    ) -> Result<ChatThreadListResponse, DaemonError> {
        let store = ChatStore::new(canonical_project)?;
        let scan = store.scan_threads()?;
        Ok(ChatThreadListResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            threads: scan.threads,
            unreadable: scan.unreadable,
            more_unreadable: scan.more_unreadable,
        })
    }

    pub async fn get_thread(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Result<ChatThreadResponse, DaemonError> {
        let store = ChatStore::new(canonical_project)?;
        let (thread, live_sequence) = self
            .load_thread_as_running(canonical_project, &store, thread_id)
            .await?;
        Ok(ChatThreadResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            thread,
            live_sequence,
        })
    }

    /// Like [`load_current_thread`], for a thread that may have no runtime.
    async fn load_thread_as_running(
        &self,
        canonical_project: &Path,
        store: &ChatStore,
        thread_id: &str,
    ) -> Result<(ChatThread, Option<u64>), DaemonError> {
        validate_thread_id(thread_id)?;
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        let existing = self.threads.lock().await.get(&key).cloned();
        let runtime = match existing {
            Some(runtime) => runtime,
            None => {
                let thread = store.load_thread(thread_id)?;
                if thread.turns.iter().all(|t| t.status != TurnStatus::Running) {
                    return Ok((thread, None));
                }
                self.get_or_insert_runtime(canonical_project, thread_id, None)
                    .await
            }
        };
        Ok(load_current_thread(&runtime, store, thread_id).await?)
    }

    /// Updates a thread's live ACP session config option and/or fallback permission policy,
    /// persists the resulting preferences on the chat thread, and broadcasts a
    /// [`WsServerMessage::ChatSessionConfigUpdated`] snapshot.
    pub async fn set_config(
        &self,
        canonical_project: &Path,
        req: &ChatSetConfigRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
    ) -> Result<ChatSetConfigResponse, DaemonError> {
        validate_thread_id(&req.thread_id)?;
        match (&req.config_id, &req.value) {
            (Some(id), Some(value)) => {
                if id.is_empty() || value.is_empty() {
                    return Err(DaemonError::Acp(AcpError::InvalidConfigOption {
                        reason: "config_id and value must be non-empty".to_string(),
                    }));
                }
            }
            (Some(_), None) => {
                return Err(DaemonError::Acp(AcpError::InvalidConfigOption {
                    reason: "value is required when config_id is provided".to_string(),
                }));
            }
            (None, Some(_)) => {
                return Err(DaemonError::Acp(AcpError::InvalidConfigOption {
                    reason: "config_id is required when value is provided".to_string(),
                }));
            }
            (None, None) => {}
        }

        let store = ChatStore::new(canonical_project)?;
        let runtime = self
            .get_or_insert_runtime(canonical_project, &req.thread_id, None)
            .await;
        // Serialize config updates with prompt setup and other config updates on this thread.
        let _start_guard = runtime.turn_start_lock.lock().await;
        runtime.ensure_open()?;

        let thread = {
            let _store_guard = runtime.store_lock.lock().await;
            store.load_thread(&req.thread_id)?
        };

        let (effective_profile, force_respawn) = {
            let profile_guard = runtime.profile.lock().await;
            let has_explicit_override =
                req.profile.is_some() || req.program.is_some() || req.args.is_some();
            if has_explicit_override {
                let kind = req.profile.unwrap_or(thread.profile);
                let resolved = resolve_profile(
                    kind,
                    req.program.as_deref(),
                    req.args.as_ref(),
                    self.agents_dir.as_deref(),
                )?;
                let changed = profile_guard.as_ref() != Some(&resolved);
                (resolved, changed)
            } else if let Some(existing) = profile_guard.as_ref() {
                (existing.clone(), false)
            } else {
                let resolved =
                    resolve_profile(thread.profile, None, None, self.agents_dir.as_deref())?;
                (resolved, false)
            }
        };

        if force_respawn && has_active_turn(&runtime).await {
            return Err(DaemonError::Acp(AcpError::TurnInProgress));
        }

        let (external_mcp_configs, external_mcp_secrets) =
            resolve_external_mcp_for_session(self.config_dir.as_deref())?;
        let scrub_secrets = active_and_resolved_secrets(&runtime, &external_mcp_secrets).await;
        let external_mcp_changed = {
            let guard = runtime.last_external_mcp_configs.lock().await;
            guard.as_ref() != Some(&external_mcp_configs)
        };
        let force_respawn = force_respawn || (external_mcp_changed && !has_active_turn(&runtime).await);

        // Replays saved preferences when this call has to spawn (or respawn) the live session.
        let outcome: Result<(Arc<AcpSession>, SessionConfigState, ChatThreadPreferences), DaemonError> =
            async {
                let mut session = ensure_live_session(
                    &runtime,
                    &effective_profile,
                    canonical_project,
                    &req.thread_id,
                    self.mcp_security.as_ref(),
                    &external_mcp_configs,
                    &external_mcp_secrets,
                    None,
                    &thread.preferences,
                    force_respawn,
                )
                .await?;
                // Idle agents may have exited while cached; probe without disturbing an active turn.
                if !has_active_turn(&runtime).await && session.cancel().await.is_err() {
                    session = ensure_live_session(
                        &runtime,
                        &effective_profile,
                        canonical_project,
                        &req.thread_id,
                        self.mcp_security.as_ref(),
                        &external_mcp_configs,
                        &external_mcp_secrets,
                        None,
                        &thread.preferences,
                        true,
                    )
                    .await?;
                }

                let mut config_update: Option<(SessionConfigCategory, String)> = None;
                let session_config = match (req.config_id.as_deref(), req.value.as_deref()) {
                    (Some(config_id), Some(value)) => {
                        let prior_config = session.session_config().await;
                        let category = prior_config
                            .find_option(config_id)
                            .map(|option| option.category);
                        let mut result = session.set_config_option(config_id, value).await;
                        if matches!(result, Err(AcpError::SessionClosed))
                            && !has_active_turn(&runtime).await
                        {
                            session = ensure_live_session(
                                &runtime,
                                &effective_profile,
                                canonical_project,
                                &req.thread_id,
                                self.mcp_security.as_ref(),
                                &external_mcp_configs,
                                &external_mcp_secrets,
                                None,
                                &thread.preferences,
                                true,
                            )
                            .await?;
                            result = session.set_config_option(config_id, value).await;
                        }
                        let updated = result?;
                        if let Some(category) = category {
                            config_update = Some((category, value.to_string()));
                        }
                        updated
                    }
                    _ => session.session_config().await,
                };

                // Reload the latest thread under the store lock and merge only this call's changed
                // fields so concurrent turn persistence never loses updates or resurrects old policy.
                let preferences = {
                    let _store_guard = runtime.store_lock.lock().await;
                    let mut latest = store.load_thread(&req.thread_id)?;
                    let mut preferences = latest.preferences.clone();
                    if let Some((category, value)) = config_update.as_ref() {
                        match category {
                            SessionConfigCategory::Model => {
                                preferences.model_id = Some(value.clone());
                                let effort_still_valid =
                                    preferences.effort_id.as_deref().is_some_and(|effort| {
                                        session_config.effort_option().is_some_and(|option| {
                                            option.options.iter().any(|choice| choice.value == effort)
                                        })
                                    });
                                if !effort_still_valid {
                                    preferences.effort_id = None;
                                }
                            }
                            SessionConfigCategory::ThoughtLevel => {
                                preferences.effort_id = Some(value.clone());
                            }
                            SessionConfigCategory::Mode => {
                                preferences.mode_id = Some(value.clone());
                            }
                            SessionConfigCategory::Other => {}
                        }
                    }
                    if let Some(policy) = req.fallback_permission_policy {
                        preferences.fallback_permission_policy = policy;
                    }
                    latest.profile = effective_profile.kind;
                    latest.preferences = preferences.clone();
                    latest.updated_at = now_rfc3339();
                    store.save_thread(&latest)?;
                    preferences
                };

                Ok((session, session_config, preferences))
            }
            .await;

        let (session, mut session_config, preferences) = match outcome {
            Ok(triple) => triple,
            Err(err) => {
                rollback_respawned_session(&runtime, force_respawn).await;
                return Err(scrub_daemon_error_secrets(err, &scrub_secrets));
            }
        };
        let scrub_secrets = active_and_resolved_secrets(&runtime, &scrub_secrets).await;
        scrub_session_config_secrets(&mut session_config, &scrub_secrets);

        // Commit the candidate profile only after active-turn and persistence checks succeeded.
        {
            let mut profile_guard = runtime.profile.lock().await;
            *profile_guard = Some(effective_profile.clone());
        }

        let prompt_capabilities = session.initialize_result().prompt_capabilities;
        let project_dir = canonical_project.to_string_lossy().into_owned();
        let _ = ws_tx.send(WsServerMessage::ChatSessionConfigUpdated {
            project_dir: project_dir.clone(),
            thread_id: req.thread_id.clone(),
            session_config: session_config.clone(),
            preferences: preferences.clone(),
            prompt_capabilities,
        });

        Ok(ChatSetConfigResponse {
            project_dir,
            thread_id: req.thread_id.clone(),
            session_config,
            preferences,
            prompt_capabilities,
        })
    }

    pub async fn send_prompt(
        &self,
        canonical_project: &Path,
        req: &ChatPromptRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        let resolved_attachments = resolve_attachments_from_disk(canonical_project, &req.attachments)?;
        self.send_prompt_with_snapshot_hook(
            canonical_project,
            req,
            ws_tx,
            resolved_attachments,
            None,
        )
        .await
    }

    pub(crate) async fn send_prompt_with_snapshot_hook(
        &self,
        canonical_project: &Path,
        req: &ChatPromptRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
        resolved_attachments: Vec<ResolvedChatAttachment>,
        post_turn_snapshot: Option<PostTurnSnapshotCallback>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        self.send_prompt_with_context_and_snapshot_hook(
            canonical_project,
            req,
            ws_tx,
            resolved_attachments,
            None,
            post_turn_snapshot,
        )
        .await
    }

    pub(crate) async fn send_prompt_with_context_and_snapshot_hook(
        &self,
        canonical_project: &Path,
        req: &ChatPromptRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
        resolved_attachments: Vec<ResolvedChatAttachment>,
        session_context: Option<RenderedSessionContext>,
        post_turn_snapshot: Option<PostTurnSnapshotCallback>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        validate_thread_id(&req.thread_id)?;
        if req.attachments.len() > MAX_ATTACHMENTS_PER_PROMPT
            || resolved_attachments.len() > MAX_ATTACHMENTS_PER_PROMPT
        {
            let actual = req
                .attachments
                .len()
                .max(resolved_attachments.len());
            return Err(DaemonError::Acp(AcpError::AttachmentRejected {
                reason: format!(
                    "prompt has {actual} attachments, exceeding maximum of {MAX_ATTACHMENTS_PER_PROMPT}"
                ),
            }));
        }
        if req.prompt.trim().is_empty() && req.attachments.is_empty() {
            return Err(DaemonError::InvalidChatPrompt {
                reason: "prompt cannot be empty without attachments",
            });
        }
        if req.prompt.len() > DEFAULT_MAX_ACP_MESSAGE_BYTES {
            return Err(DaemonError::PayloadTooLarge {
                actual: req.prompt.len(),
                max: DEFAULT_MAX_ACP_MESSAGE_BYTES,
            });
        }

        let store = ChatStore::new(canonical_project)?;
        let runtime = self
            .get_or_insert_runtime(canonical_project, &req.thread_id, None)
            .await;

        // Serialize concurrent send_prompt setup on the same thread without blocking cancel_turn.
        let _start_guard = runtime.turn_start_lock.lock().await;

        // Serialize turn registration and `turn_mutation` arming against `POST /v1/chats/undo-turn`
        // on the same project. Released immediately after `turn_mutation` is armed so slow ACP
        // subprocess startup or streaming never holds the per-project gate.
        let project_gate = self.project_turn_gate(canonical_project).await;
        let project_gate_guard = project_gate.lock().await;
        {
            let key = (canonical_project.to_path_buf(), req.thread_id.clone());
            let mut map = self.threads.lock().await;
            runtime.ensure_open()?;
            map.entry(key).or_insert_with(|| Arc::clone(&runtime));
        }

        // Check in-flight status before doing anything else.
        {
            let mut in_flight = runtime.in_flight.lock().await;
            if let Some(active) = in_flight.as_ref() {
                if !active.task.is_finished() {
                    return Err(DaemonError::Acp(AcpError::TurnInProgress));
                }
                *in_flight = None;
            }
        }

        let (mut thread, _) = load_current_thread(&runtime, &store, &req.thread_id).await?;

        // Resolve user-scoped External MCP Servers strictly in memory BEFORE saving the Running
        // turn so missing secrets fail cleanly without mutating the thread or crashing zondad.
        let (external_mcp_configs, external_mcp_secrets) =
            resolve_external_mcp_for_session(self.config_dir.as_deref())?;
        let scrub_secrets = active_and_resolved_secrets(&runtime, &external_mcp_secrets).await;
        let external_mcp_changed = {
            let guard = runtime.last_external_mcp_configs.lock().await;
            guard.as_ref() != Some(&external_mcp_configs)
        };

        // Resolve effective ACP profile and determine whether a fresh subprocess is needed.
        let (effective_profile, force_respawn, previous_profile) = {
            let profile_guard = runtime.profile.lock().await;
            let previous = profile_guard.clone();
            let has_explicit_override =
                req.profile.is_some() || req.program.is_some() || req.args.is_some();
            let (resolved, changed) = if has_explicit_override {
                let kind = req.profile.unwrap_or(thread.profile);
                let resolved = resolve_profile(
                    kind,
                    req.program.as_deref(),
                    req.args.as_ref(),
                    self.agents_dir.as_deref(),
                )?;
                let changed = profile_guard.as_ref() != Some(&resolved);
                (resolved, changed)
            } else if let Some(existing) = profile_guard.as_ref() {
                (existing.clone(), false)
            } else {
                let resolved =
                    resolve_profile(thread.profile, None, None, self.agents_dir.as_deref())?;
                (resolved, false)
            };
            (resolved, changed || external_mcp_changed, previous)
        };

        // Build and persist the Running turn BEFORE starting the ACP subprocess or writing
        // `session/prompt` so turn-count (`TooManyTurns`) and file-size (`FileTooLarge`) bounds
        // fail cleanly without letting an untracked agent act on the prompt.
        let previous_thread = thread.clone();
        let turn_index = thread
            .turns
            .last()
            .map_or(1, |t| t.turn_index.saturating_add(1));
        let turn_id = format!("turn-{turn_index}");
        let started_at = now_rfc3339();
        let project_str = canonical_project.to_string_lossy().into_owned();

        let initial_turn = ChatTurn {
            turn_id: turn_id.clone(),
            turn_index,
            prompt: req.prompt.clone(),
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            attachments: Vec::new(),
            status: TurnStatus::Running,
            stop_reason: None,
            error: None,
            started_at,
            completed_at: None,
            snapshot_link: None,
            diff_summary: None,
        };

        let stream = TurnStream {
            store: store.clone(),
            project_dir: project_str.clone(),
            thread_id: req.thread_id.clone(),
            turn_id: turn_id.clone(),
            ws_tx,
        };
        let (saved_bytes, abandoned_guard) = {
            let _store_guard = runtime.store_lock.lock().await;
            // Closing ends the running turn under this lock, so it either sees this one or is seen.
            runtime.ensure_open()?;
            thread.profile = effective_profile.kind;
            thread.updated_at = now_rfc3339();
            thread.turns.push(initial_turn.clone());
            let _ = store.save_thread(&thread)?;
            let saved_bytes = serde_json::to_string_pretty(&thread)
                .map(|s| s.len().saturating_add(1))
                .unwrap_or(DEFAULT_MAX_CHAT_FILE_BYTES);
            runtime.live_turn.set(LiveTurn::new(
                initial_turn,
                DEFAULT_MAX_CHAT_FILE_BYTES
                    .saturating_sub(saved_bytes)
                    .saturating_sub(TURN_END_BYTES),
                scrub_secrets.clone(),
                stream.clone(),
            ));
            let abandoned_guard = AbandonedTurnGuard {
                runtime: Arc::clone(&runtime),
                turn_id: turn_id.clone(),
            };
            (saved_bytes, abandoned_guard)
        };
        // Commit the candidate profile only after the turn was saved within thread limits.
        {
            let mut profile_guard = runtime.profile.lock().await;
            *profile_guard = Some(effective_profile.clone());
        }

        // Initialize turn mutation tracking BEFORE starting the ACP turn so immediate MCP tool
        // calls correlate cleanly with this turn.
        {
            let mut mut_guard = runtime.turn_mutation.lock().await;
            *mut_guard = Some(TurnMutationState {
                turn_id: turn_id.clone(),
                pre_turn_snapshot_id: None,
                mutation_count: 0,
            });
        }
        drop(project_gate_guard);

        // Ensure live ACP subprocess session and start the prompt; roll back the saved turn if
        // spawning, encoding attachments, or sending `session/prompt` fails so no dangling
        // Running turn persists.
        let start_result: Result<
            (Arc<AcpSession>, zonda_acp::PromptTurnHandle, Vec<ChatAttachmentRecord>),
            DaemonError,
        > = async {
            let session = ensure_live_session(
                &runtime,
                &effective_profile,
                canonical_project,
                &req.thread_id,
                self.mcp_security.as_ref(),
                &external_mcp_configs,
                &external_mcp_secrets,
                session_context.as_ref(),
                &thread.preferences,
                force_respawn,
            )
            .await?;
            let (blocks, records) =
                build_prompt_blocks(&session, &req.prompt, &resolved_attachments)?;

            match session
                .start_prompt_blocks_with_context(blocks, session_context.as_ref())
                .await
            {
                Ok(handle) => Ok((session, handle, records)),
                Err(AcpError::SessionClosed) => {
                    let fresh = ensure_live_session(
                        &runtime,
                        &effective_profile,
                        canonical_project,
                        &req.thread_id,
                        self.mcp_security.as_ref(),
                        &external_mcp_configs,
                        &external_mcp_secrets,
                        session_context.as_ref(),
                        &thread.preferences,
                        true,
                    )
                    .await?;
                    let (blocks, records) =
                        build_prompt_blocks(&fresh, &req.prompt, &resolved_attachments)?;
                    let handle = fresh
                        .start_prompt_blocks_with_context(blocks, session_context.as_ref())
                        .await?;
                    Ok((fresh, handle, records))
                }
                Err(err) => Err(DaemonError::Acp(err)),
            }
        }
        .await;

        let (session, turn_handle, attachment_records) = match start_result {
            Ok(triple) => triple,
            Err(err) => {
                {
                    let mut mut_guard = runtime.turn_mutation.lock().await;
                    if mut_guard.as_ref().is_some_and(|m| m.turn_id == turn_id) {
                        *mut_guard = None;
                    }
                }
                rollback_respawned_session(&runtime, force_respawn).await;
                let _store_guard = runtime.store_lock.lock().await;
                // A turn that is no longer there was closed meanwhile and is saved as ended.
                if runtime.live_turn.take(&turn_id).is_some() {
                    let _ = store.save_thread(&previous_thread);
                }
                let mut profile_guard = runtime.profile.lock().await;
                *profile_guard = previous_profile;
                return Err(scrub_daemon_error_secrets(err, &scrub_secrets));
            }
        };
        let turn_secrets = active_and_resolved_secrets(&runtime, &external_mcp_secrets).await;
        let is_wanted = runtime
            .live_turn
            .with(&turn_id, |live| {
                live.max_output_bytes = live
                    .max_output_bytes
                    .saturating_sub(json_pretty_byte_cost(&attachment_records));
                live.turn.attachments = attachment_records;
                live.secrets.clone_from(&turn_secrets);
            })
            .is_some();
        if !is_wanted {
            // The chat was closed while the agent was starting.
            drop(turn_handle);
            teardown_runtime(&runtime).await;
            return Err(DaemonError::Acp(AcpError::SessionClosed));
        }

        let runtime_bg = Arc::clone(&runtime);
        let session_bg = Arc::clone(&session);
        let project_path_bg = canonical_project.to_path_buf();

        // Hold `in_flight` across `tokio::spawn` (non-blocking) so a fast-completing turn task
        // cannot clear `in_flight` before this slot is populated.
        {
            let mut in_flight = runtime.in_flight.lock().await;
            let task = tokio::spawn(async move {
                let _abandoned_guard = abandoned_guard;
                drive_turn_stream(
                    runtime_bg,
                    session_bg,
                    stream,
                    project_path_bg,
                    progress_pause(saved_bytes as u64),
                    turn_handle,
                    turn_secrets,
                    post_turn_snapshot,
                )
                .await;
            });
            *in_flight = Some(InFlightTurn {
                turn_id: turn_id.clone(),
                session,
                task,
            });
        }

        Ok(ChatPromptResponse {
            project_dir: project_str,
            thread_id: req.thread_id.clone(),
            turn_id,
            turn_index,
        })
    }

    pub async fn cancel_turn(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Result<ChatCancelResponse, DaemonError> {
        validate_thread_id(thread_id)?;
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        let runtime_opt = {
            let map = self.threads.lock().await;
            map.get(&key).cloned()
        };

        let project_str = canonical_project.to_string_lossy().into_owned();
        if let Some(runtime) = runtime_opt {
            let active_session = {
                let guard = runtime.in_flight.lock().await;
                guard
                    .as_ref()
                    .filter(|t| !t.task.is_finished())
                    .map(|t| Arc::clone(&t.session))
            };
            if let Some(session) = active_session {
                if let Err(err) = session.cancel().await {
                    let secrets = runtime.active_external_mcp_secrets.lock().await.clone();
                    return Err(scrub_daemon_error_secrets(DaemonError::Acp(err), &secrets));
                }
                return Ok(ChatCancelResponse {
                    project_dir: project_str,
                    thread_id: thread_id.to_string(),
                    cancelled: true,
                });
            }
        }

        // Verify thread exists on disk so missing threads return 404 consistently.
        let store = ChatStore::new(canonical_project)?;
        self.load_thread_as_running(canonical_project, &store, thread_id)
            .await?;
        Ok(ChatCancelResponse {
            project_dir: project_str,
            thread_id: thread_id.to_string(),
            cancelled: false,
        })
    }

    /// Passes the person's answer to a permission request on to the agent that asked. A
    /// question that is no longer open (already answered, or its turn has ended) is reported
    /// as `answered: false` rather than as an error, since two clients may race to answer.
    pub async fn answer_permission(
        &self,
        canonical_project: &Path,
        req: &ChatPermissionAnswerRequest,
    ) -> Result<ChatPermissionAnswerResponse, DaemonError> {
        validate_thread_id(&req.thread_id)?;
        let key = (canonical_project.to_path_buf(), req.thread_id.clone());
        let runtime_opt = {
            let map = self.threads.lock().await;
            map.get(&key).cloned()
        };
        let active_session = match &runtime_opt {
            Some(runtime) => {
                let guard = runtime.in_flight.lock().await;
                guard
                    .as_ref()
                    .filter(|t| !t.task.is_finished())
                    .map(|t| Arc::clone(&t.session))
            }
            None => None,
        };

        let answered = match active_session {
            Some(session) => {
                let decision = match &req.option_id {
                    Some(option_id) => PermissionDecision::Selected {
                        option_id: option_id.clone(),
                    },
                    None => PermissionDecision::Cancelled,
                };
                match session.respond_permission(&req.request_id, &decision).await {
                    Ok(()) => true,
                    Err(AcpError::UnknownPermissionRequest { .. } | AcpError::SessionClosed) => {
                        false
                    }
                    Err(err) => {
                        let secrets = match &runtime_opt {
                            Some(runtime) => {
                                runtime.active_external_mcp_secrets.lock().await.clone()
                            }
                            None => Vec::new(),
                        };
                        return Err(scrub_daemon_error_secrets(DaemonError::Acp(err), &secrets));
                    }
                }
            }
            None => {
                // Verify the thread exists on disk so missing threads return 404 consistently.
                let store = ChatStore::new(canonical_project)?;
                let _ = store.load_thread(&req.thread_id)?;
                false
            }
        };

        Ok(ChatPermissionAnswerResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            thread_id: req.thread_id.clone(),
            request_id: req.request_id.clone(),
            answered,
        })
    }

    /// Has to run to its end: a chat that is only half closed starts nothing any more.
    pub async fn close_thread(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Result<ChatCloseResponse, DaemonError> {
        validate_thread_id(thread_id)?;
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        // The runtime stays in the map until its turn is saved, so that nobody reading the chat
        // meanwhile takes the turn for one that a dead daemon left behind.
        let runtime_opt = {
            let map = self.threads.lock().await;
            map.get(&key).cloned().inspect(|runtime| {
                runtime.is_closing.store(true, Ordering::SeqCst);
            })
        };

        let project_str = canonical_project.to_string_lossy().into_owned();
        if let Some(runtime) = runtime_opt {
            teardown_runtime(&runtime).await;
            let unsaved_turn = runtime.unsaved_turn.lock().await.take();
            {
                let mut map = self.threads.lock().await;
                if map.get(&key).is_some_and(|known| Arc::ptr_eq(known, &runtime)) {
                    map.remove(&key);
                }
                if unsaved_turn.is_some() {
                    let runtime = map
                        .entry(key)
                        .or_insert_with(|| Arc::new(ActiveThreadRuntime::new(None)));
                    *runtime.unsaved_turn.lock().await = unsaved_turn;
                }
            }
            return Ok(ChatCloseResponse {
                project_dir: project_str,
                thread_id: thread_id.to_string(),
                closed: true,
            });
        }

        let store = ChatStore::new(canonical_project)?;
        let _ = store.load_thread(thread_id)?;
        Ok(ChatCloseResponse {
            project_dir: project_str,
            thread_id: thread_id.to_string(),
            closed: false,
        })
    }

    /// Returns true if any chat thread for `canonical_project` has an active or starting turn.
    pub async fn has_active_turn_for_project(&self, canonical_project: &Path) -> bool {
        let runtimes: Vec<Arc<ActiveThreadRuntime>> = {
            let map = self.threads.lock().await;
            map.iter()
                .filter(|((proj, _), _)| proj == canonical_project)
                .map(|(_, runtime)| Arc::clone(runtime))
                .collect()
        };
        for runtime in runtimes {
            if runtime_has_active_turn(&runtime).await {
                return true;
            }
        }
        false
    }

    /// Returns true if any chat thread for `canonical_project` has an active or starting turn or a
    /// live ACP subprocess session.
    pub async fn has_active_session_or_turn_for_project(&self, canonical_project: &Path) -> bool {
        let runtimes: Vec<Arc<ActiveThreadRuntime>> = {
            let map = self.threads.lock().await;
            map.iter()
                .filter(|((proj, _), _)| proj == canonical_project)
                .map(|(_, runtime)| Arc::clone(runtime))
                .collect()
        };
        for runtime in runtimes {
            if runtime_has_active_turn(&runtime).await {
                return true;
            }
            if runtime.acp().is_some() {
                return true;
            }
        }
        false
    }

    /// Removes idle cached thread runtime entries for `canonical_project` (only those with no
    /// active/starting turn, no live ACP subprocess and no turn that still has to be saved).
    pub async fn cleanup_idle_threads_for_project(&self, canonical_project: &Path) {
        let candidates: Vec<((PathBuf, String), Arc<ActiveThreadRuntime>)> = {
            let map = self.threads.lock().await;
            map.iter()
                .filter(|((proj, _), _)| proj == canonical_project)
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut removable = Vec::new();
        for (key, runtime) in candidates {
            let has_active_turn = runtime_has_active_turn(&runtime).await;
            let has_acp = runtime.acp().is_some();
            let has_unsaved_turn = runtime.unsaved_turn.lock().await.is_some();
            if !has_active_turn && !has_acp && !has_unsaved_turn {
                removable.push(key);
            }
        }
        let still_has_threads = {
            let mut map = self.threads.lock().await;
            for key in removable {
                let _ = map.remove(&key);
            }
            map.keys().any(|(proj, _)| proj == canonical_project)
        };
        if !still_has_threads {
            let mut gates = self.project_turn_gates.lock().await;
            if gates
                .get(canonical_project)
                .is_some_and(|gate| Arc::strong_count(gate) == 1)
            {
                let _ = gates.remove(canonical_project);
            }
        }
    }

    /// Cancels and reaps every live ACP subprocess and revokes all session MCP tokens when
    /// `zondad` shuts down cleanly.
    pub async fn shutdown_all(&self) {
        if let Some(sec) = &self.mcp_security {
            sec.revoke_all_mcp_session_tokens();
        }
        let runtimes: Vec<Arc<ActiveThreadRuntime>> = {
            let map = self.threads.lock().await;
            map.values()
                .inspect(|runtime| runtime.is_closing.store(true, Ordering::SeqCst))
                .cloned()
                .collect()
        };
        for runtime in runtimes {
            teardown_runtime(&runtime).await;
        }
        self.threads.lock().await.clear();
        self.project_turn_gates.lock().await.clear();
    }
}

fn resolve_profile(
    kind: AgentProfileKind,
    program: Option<&str>,
    args: Option<&Vec<String>>,
    agents_dir: Option<&Path>,
) -> Result<AgentProfile, DaemonError> {
    let profile = match program {
        Some(prog) => {
            AgentProfile::custom(kind, PathBuf::from(prog), args.cloned().unwrap_or_default())
        }
        None => {
            let mut base = AgentProfile::for_kind_in(kind, agents_dir)?;
            if let Some(custom_args) = args {
                base.args = custom_args.clone();
            }
            base
        }
    };
    profile.validate()?;
    Ok(profile)
}

async fn rollback_respawned_session(runtime: &ActiveThreadRuntime, force_respawn: bool) {
    if force_respawn && let Some(stale) = runtime.take_session().await {
        let _ = stale.shutdown().await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn ensure_live_session(
    runtime: &ActiveThreadRuntime,
    profile: &AgentProfile,
    canonical_project: &Path,
    thread_id: &str,
    mcp_security: Option<&SecurityState>,
    external_mcp_configs: &[McpServerConfig],
    external_mcp_secrets: &[String],
    initial_context: Option<&RenderedSessionContext>,
    preferences: &ChatThreadPreferences,
    force_respawn: bool,
) -> Result<Arc<AcpSession>, DaemonError> {
    let old_session = {
        let mut guard = runtime.acp();
        if !force_respawn && let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        guard.take()
    };

    let prior_secrets = {
        let mut sec_guard = runtime.active_external_mcp_secrets.lock().await;
        std::mem::take(&mut *sec_guard)
    };
    *runtime.last_external_mcp_configs.lock().await = None;

    if let Some(old) = old_session {
        let _ = old.shutdown().await;
    }

    let mut mcp_servers = match mcp_security {
        Some(sec) => {
            let session_token =
                sec.issue_mcp_session_token(canonical_project.to_path_buf(), thread_id.to_string())?;
            let server_token = session_token.as_str().to_string();
            runtime.set_mcp_token(Some(session_token));
            // Closing revokes the token it finds; it may have looked before there was one.
            runtime.ensure_open().inspect_err(|_| runtime.set_mcp_token(None))?;
            let url = format!(
                "http://127.0.0.1:{}{}",
                sec.expected_port(),
                MCP_ENDPOINT_PATH
            );
            let cfg = build_zonda_mcp_server_config(&url, &server_token)?;
            vec![cfg]
        }
        None => Vec::new(),
    };
    mcp_servers.extend(external_mcp_configs.iter().cloned());

    let spawned =
        match AcpSession::spawn_with_context(profile, canonical_project, mcp_servers, initial_context)
            .await
        {
        Ok(session) => Arc::new(session),
        Err(err) => {
            runtime.set_mcp_token(None);
            let scrub = merge_secret_lists(&prior_secrets, external_mcp_secrets);
            return Err(DaemonError::Acp(scrub_acp_error_secrets(err, &scrub)));
        }
    };
    replay_saved_preferences(&spawned, preferences).await;
    if !spawned.initialize_result().supports_mcp_http {
        runtime.set_mcp_token(None);
    }
    {
        let mut cfg_guard = runtime.last_external_mcp_configs.lock().await;
        *cfg_guard = Some(external_mcp_configs.to_vec());
    }
    {
        let mut sec_guard = runtime.active_external_mcp_secrets.lock().await;
        *sec_guard = external_mcp_secrets.to_vec();
    }
    *runtime.acp() = Some(Arc::clone(&spawned));
    if let Err(closed) = runtime.ensure_open() {
        // Closing may have looked for a session before there was one.
        let _ = runtime.take_session().await;
        let _ = spawned.shutdown().await;
        return Err(closed);
    }
    Ok(spawned)
}

fn merge_secret_lists(primary: &[String], extra: &[String]) -> Vec<String> {
    if extra.is_empty() {
        return primary.to_vec();
    }
    if primary.is_empty() {
        return extra.to_vec();
    }
    let mut merged = Vec::with_capacity(primary.len().saturating_add(extra.len()));
    merged.extend(primary.iter().filter(|s| !s.is_empty()).cloned());
    merged.extend(extra.iter().filter(|s| !s.is_empty()).cloned());
    merged.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    merged.dedup();
    merged
}

async fn active_and_resolved_secrets(
    runtime: &ActiveThreadRuntime,
    resolved: &[String],
) -> Vec<String> {
    let active = runtime.active_external_mcp_secrets.lock().await.clone();
    merge_secret_lists(&active, resolved)
}

fn resolve_external_mcp_for_session(
    config_dir: Option<&Path>,
) -> Result<(Vec<McpServerConfig>, Vec<String>), DaemonError> {
    let Some(cfg_dir) = config_dir else {
        return Ok((Vec::new(), Vec::new()));
    };
    let registry = ExternalMcpRegistry::load(cfg_dir)?;
    if registry.servers.iter().all(|s| !s.enabled) {
        return Ok((Vec::new(), Vec::new()));
    }
    let user_secrets = load_optional_user_secret_store(cfg_dir);
    let (configs, mut sensitive_values) =
        registry.resolve_enabled_servers_with_secrets(|kind, key| match kind {
            SecretRefKind::Env => std::env::var(key).ok().filter(|v| !v.is_empty()),
            SecretRefKind::Secret => user_secrets.get(key).cloned().filter(|v| !v.is_empty()),
        })?;
    sensitive_values.retain(|s| !s.is_empty());
    sensitive_values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    sensitive_values.dedup();
    Ok((configs, sensitive_values))
}

/// One secret replaced by [`REDACTED_VALUE`]: the bytes it took up in the original text, and
/// where the marker ends in the redacted text.
struct Redaction {
    original: std::ops::Range<usize>,
    redacted_end: usize,
}

/// Where byte `offset` of the original text is in the redacted text. Inside a secret, it moves
/// to just after the marker, so that the marker stays whole.
fn offset_after_redaction(redactions: &[Redaction], offset: usize) -> usize {
    let started_before = redactions.partition_point(|r| r.original.start < offset);
    match started_before.checked_sub(1).and_then(|i| redactions.get(i)) {
        Some(last) => last
            .redacted_end
            .saturating_add(offset.saturating_sub(last.original.end)),
        None => offset,
    }
}

fn scrub_string_secrets(text: &mut String, secrets: &[String]) {
    redact_string_secrets(text, secrets);
}

/// How much of a secret has to be at the end of a text to be taken for its start: this many
/// bytes, or half of a short secret. Less gives nothing away, and most texts end in the first
/// letter of some secret.
const MIN_PARTIAL_SECRET_BYTES: usize = 4;

/// Cuts the start of a secret off the end of `text`: the agent may still be streaming the rest.
/// This has to happen before secrets are redacted. The start of one may be the whole of another,
/// and with a marker in its place nobody would recognise what follows.
fn hold_back_partial_secret(text: &mut String, secrets: &[String]) {
    let is_partial = |start: usize| {
        let tail = text.get(start..).unwrap_or("");
        secrets.iter().any(|secret| {
            secret.len() > tail.len()
                && tail.len() >= MIN_PARTIAL_SECRET_BYTES.min(secret.len().div_ceil(2))
                && secret.starts_with(tail)
        })
    };
    let longest = secrets.iter().map(String::len).max().unwrap_or(0);
    let from = text.len().saturating_sub(longest);
    let Some(mut cut) = (from..text.len()).find(|&start| is_partial(start)) else {
        return;
    };
    // A whole secret that ends in the start of another one must not be cut in two: what is left
    // would not be recognised either.
    let whole_secret_across = |cut: usize| {
        (cut.saturating_sub(longest)..cut).find(|&start| {
            let rest = text.get(start..).unwrap_or("");
            secrets.iter().any(|secret| {
                start.saturating_add(secret.len()) > cut && rest.starts_with(secret.as_str())
            })
        })
    };
    while let Some(start) = whole_secret_across(cut) {
        cut = start;
    }
    text.truncate(cut);
}

/// Prepares a running turn for the disk: without secrets, and without the start of one that is
/// still arriving.
pub(crate) fn scrub_unfinished_turn_secrets(turn: &mut ChatTurn, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    hold_back_partial_secret(&mut turn.assistant_text, secrets);
    if let Some(thought) = turn.thought_text.as_mut() {
        hold_back_partial_secret(thought, secrets);
    }
    let end = turn.assistant_text.len() as u64;
    for step in &mut turn.steps {
        if let Some(offset) = step.text_offset.as_mut() {
            *offset = end.min(*offset);
        }
        for_each_step_text(step, &mut |text| hold_back_partial_secret(text, secrets));
    }
    scrub_turn_secrets(turn, secrets);
}

/// Replaces every secret in `text` and returns what was replaced, in text order.
fn redact_string_secrets(text: &mut String, secrets: &[String]) -> Vec<Redaction> {
    let mut redactions = Vec::new();
    if secrets.is_empty() || text.is_empty() {
        return redactions;
    }

    // Cache the next byte offset for each secret that occurs in `text` and prune absent secrets
    // immediately so scrubbing stays O(|text| * |secrets|) rather than re-scanning quadratically.
    let mut active: Vec<(&str, usize)> = Vec::with_capacity(secrets.len());
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        if let Some(pos) = text.find(secret.as_str()) {
            active.push((secret.as_str(), pos));
        }
    }
    if active.is_empty() {
        return redactions;
    }

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while !active.is_empty() && cursor < text.len() {
        let mut best_pos = usize::MAX;
        let mut best_len = 0usize;
        for &(secret, pos) in &active {
            if pos < best_pos || (pos == best_pos && secret.len() > best_len) {
                best_pos = pos;
                best_len = secret.len();
            }
        }
        if best_pos == usize::MAX {
            break;
        }

        if let Some(before) = text.get(cursor..best_pos) {
            out.push_str(before);
        }
        out.push_str(REDACTED_VALUE);
        cursor = best_pos.saturating_add(best_len);
        redactions.push(Redaction {
            original: best_pos..cursor,
            redacted_end: out.len(),
        });

        let tail = text.get(cursor..).unwrap_or("");
        active.retain_mut(|(secret, next_pos)| {
            if *next_pos >= cursor {
                return true;
            }
            if let Some(rel) = tail.find(*secret) {
                *next_pos = cursor.saturating_add(rel);
                true
            } else {
                false
            }
        });
    }

    if let Some(rest) = text.get(cursor..) {
        out.push_str(rest);
    }
    *text = out;
    redactions
}

fn scrub_json_value_secrets(value: &mut serde_json::Value, secrets: &[String]) {
    for_each_json_text(value, &mut |text| scrub_string_secrets(text, secrets));
}

/// Changes every string in `value`, object keys included.
fn for_each_json_text(value: &mut serde_json::Value, change: &mut impl FnMut(&mut String)) {
    match value {
        serde_json::Value::String(s) => change(s),
        serde_json::Value::Array(arr) => {
            for item in arr {
                for_each_json_text(item, change);
            }
        }
        serde_json::Value::Object(map) => {
            let old = std::mem::take(map);
            for (mut k, mut v) in old {
                change(&mut k);
                for_each_json_text(&mut v, change);
                map.insert(k, v);
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

/// Changes every text in `step` but its id, which later updates of the step refer to.
fn for_each_step_text(step: &mut ToolCallRecord, change: &mut impl FnMut(&mut String)) {
    change(&mut step.title);
    if let Some(kind) = step.kind.as_mut() {
        change(kind);
    }
    let payloads = [step.raw_input.as_mut(), step.raw_output.as_mut()];
    for payload in payloads.into_iter().flatten() {
        for_each_json_text(payload, change);
    }
}

pub(crate) fn scrub_turn_secrets(turn: &mut ChatTurn, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    let redactions = redact_string_secrets(&mut turn.assistant_text, secrets);
    for offset in turn.steps.iter_mut().filter_map(|s| s.text_offset.as_mut()) {
        if let Ok(original) = usize::try_from(*offset) {
            *offset = offset_after_redaction(&redactions, original) as u64;
        }
    }
    if let Some(thought) = turn.thought_text.as_mut() {
        scrub_string_secrets(thought, secrets);
    }
    if let Some(err) = turn.error.as_mut() {
        scrub_string_secrets(err, secrets);
    }
    for step in &mut turn.steps {
        scrub_string_secrets(&mut step.tool_call_id, secrets);
        for_each_step_text(step, &mut |text| scrub_string_secrets(text, secrets));
    }
}

fn scrub_permission_request_secrets(
    request: &mut zonda_acp::PermissionRequest,
    secrets: &[String],
) {
    if secrets.is_empty() {
        return;
    }
    scrub_string_secrets(&mut request.tool_call_id, secrets);
    if let Some(title) = request.title.as_mut() {
        scrub_string_secrets(title, secrets);
    }
    if let Some(kind) = request.kind.as_mut() {
        scrub_string_secrets(kind, secrets);
    }
    for opt in &mut request.options {
        scrub_string_secrets(&mut opt.name, secrets);
    }
}

fn scrub_acp_error_secrets(err: AcpError, secrets: &[String]) -> AcpError {
    if secrets.is_empty() {
        return err;
    }
    match err {
        AcpError::RpcError { code, mut message } => {
            scrub_string_secrets(&mut message, secrets);
            AcpError::RpcError { code, message }
        }
        AcpError::AgentExited {
            program,
            mut detail,
        } => {
            scrub_string_secrets(&mut detail, secrets);
            AcpError::AgentExited { program, detail }
        }
        AcpError::Protocol { mut reason } => {
            scrub_string_secrets(&mut reason, secrets);
            AcpError::Protocol { reason }
        }
        AcpError::HostNotFound { mut reason } => {
            scrub_string_secrets(&mut reason, secrets);
            AcpError::HostNotFound { reason }
        }
        AcpError::HostRejected { mut reason } => {
            scrub_string_secrets(&mut reason, secrets);
            AcpError::HostRejected { reason }
        }
        AcpError::InvalidConfigOption { mut reason } => {
            scrub_string_secrets(&mut reason, secrets);
            AcpError::InvalidConfigOption { reason }
        }
        AcpError::UnknownPermissionRequest { mut request_id } => {
            scrub_string_secrets(&mut request_id, secrets);
            AcpError::UnknownPermissionRequest { request_id }
        }
        AcpError::PermissionOptionNotOffered { mut option_id } => {
            scrub_string_secrets(&mut option_id, secrets);
            AcpError::PermissionOptionNotOffered { option_id }
        }
        AcpError::AttachmentRejected { mut reason } => {
            scrub_string_secrets(&mut reason, secrets);
            AcpError::AttachmentRejected { reason }
        }
        other @ (AcpError::InvalidProfile { .. }
        | AcpError::InvalidExternalMcp { .. }
        | AcpError::TooManyExternalMcpServers { .. }
        | AcpError::MissingExternalMcpSecret { .. }
        | AcpError::ExternalMcpNotFound { .. }
        | AcpError::InvalidContext { .. }
        | AcpError::InvalidThreadId { .. }
        | AcpError::PathTraversal { .. }
        | AcpError::NotAFile { .. }
        | AcpError::NotADirectory { .. }
        | AcpError::FileTooLarge { .. }
        | AcpError::MessageTooLarge { .. }
        | AcpError::NestingTooDeep { .. }
        | AcpError::TooManyTurns { .. }
        | AcpError::UnsupportedSchemaVersion { .. }
        | AcpError::ThreadIdMismatch { .. }
        | AcpError::ThreadNotFound { .. }
        | AcpError::InvalidUtf8 { .. }
        | AcpError::MalformedJson { .. }
        | AcpError::TurnInProgress
        | AcpError::SessionClosed
        | AcpError::MockBinaryNotFound
        | AcpError::RandomFailure { .. }
        | AcpError::Io { .. }) => other,
    }
}

fn scrub_daemon_error_secrets(err: DaemonError, secrets: &[String]) -> DaemonError {
    if secrets.is_empty() {
        return err;
    }
    match err {
        DaemonError::Acp(acp_err) => DaemonError::Acp(scrub_acp_error_secrets(acp_err, secrets)),
        other => other,
    }
}

fn scrub_session_config_secrets(config: &mut SessionConfigState, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    for option in &mut config.options {
        scrub_string_secrets(&mut option.id, secrets);
        scrub_string_secrets(&mut option.name, secrets);
        if let Some(description) = option.description.as_mut() {
            scrub_string_secrets(description, secrets);
        }
        scrub_string_secrets(&mut option.current_value, secrets);
        for choice in &mut option.options {
            scrub_string_secrets(&mut choice.value, secrets);
            scrub_string_secrets(&mut choice.name, secrets);
            if let Some(description) = choice.description.as_mut() {
                scrub_string_secrets(description, secrets);
            }
            if let Some(group) = choice.group.as_mut() {
                scrub_string_secrets(group, secrets);
            }
        }
    }
}

pub(crate) fn scrub_non_message_agent_event(event: AgentEvent, secrets: &[String]) -> AgentEvent {
    if secrets.is_empty() {
        return event;
    }
    match event {
        AgentEvent::ThoughtChunk { mut text } => {
            scrub_string_secrets(&mut text, secrets);
            AgentEvent::ThoughtChunk { text }
        }
        AgentEvent::ToolCall(mut step) => {
            scrub_string_secrets(&mut step.tool_call_id, secrets);
            scrub_string_secrets(&mut step.title, secrets);
            if let Some(kind) = step.kind.as_mut() {
                scrub_string_secrets(kind, secrets);
            }
            if let Some(raw_in) = step.raw_input.as_mut() {
                scrub_json_value_secrets(raw_in, secrets);
            }
            AgentEvent::ToolCall(step)
        }
        AgentEvent::ToolCallUpdate(mut upd) => {
            scrub_string_secrets(&mut upd.tool_call_id, secrets);
            if let Some(title) = upd.title.as_mut() {
                scrub_string_secrets(title, secrets);
            }
            if let Some(raw_out) = upd.raw_output.as_mut() {
                scrub_json_value_secrets(raw_out, secrets);
            }
            AgentEvent::ToolCallUpdate(upd)
        }
        AgentEvent::ConfigOptionsUpdated { mut config } => {
            scrub_session_config_secrets(&mut config, secrets);
            AgentEvent::ConfigOptionsUpdated { config }
        }
        AgentEvent::CurrentModeUpdated { mut mode_id } => {
            scrub_string_secrets(&mut mode_id, secrets);
            AgentEvent::CurrentModeUpdated { mode_id }
        }
        AgentEvent::TurnFailed { mut error } => {
            scrub_string_secrets(&mut error, secrets);
            AgentEvent::TurnFailed { error }
        }
        other @ (AgentEvent::MessageChunk { .. } | AgentEvent::TurnCompleted { .. }) => other,
    }
}

/// Replays persisted thread preferences onto a freshly spawned ACP session in the exact order
/// model -> effort -> mode. Values the agent no longer offers are skipped without aborting spawn.
async fn replay_saved_preferences(session: &AcpSession, preferences: &ChatThreadPreferences) {
    if let Some(model_id) = preferences.model_id.as_deref() {
        replay_one_saved_option(session, SessionConfigCategory::Model, model_id).await;
    }
    if let Some(effort_id) = preferences.effort_id.as_deref() {
        replay_one_saved_option(session, SessionConfigCategory::ThoughtLevel, effort_id).await;
    }
    if let Some(mode_id) = preferences.mode_id.as_deref() {
        replay_one_saved_option(session, SessionConfigCategory::Mode, mode_id).await;
    }
}

async fn replay_one_saved_option(
    session: &AcpSession,
    category: SessionConfigCategory,
    value: &str,
) {
    let config = session.session_config().await;
    let option_id = config
        .options
        .iter()
        .find(|option| {
            option.category == category
                && option.options.iter().any(|choice| choice.value == value)
        })
        .map(|option| option.id.clone());
    let Some(option_id) = option_id else {
        return;
    };
    let _ = session.set_config_option(&option_id, value).await;
}

async fn has_active_turn(runtime: &ActiveThreadRuntime) -> bool {
    let guard = runtime.in_flight.lock().await;
    guard.as_ref().is_some_and(|turn| !turn.task.is_finished())
}

async fn load_thread_preferences(
    runtime: &ActiveThreadRuntime,
    store: &ChatStore,
    thread_id: &str,
) -> ChatThreadPreferences {
    let _store_guard = runtime.store_lock.lock().await;
    store
        .load_thread(thread_id)
        .map(|thread| thread.preferences)
        .unwrap_or_default()
}

/// Resolves request attachments against the open Project state into filesystem/text sources.
/// Missing project Smart Media / Copy Docs are reported as 404-class `DaemonError`s.
pub(crate) fn resolve_chat_attachments(
    canonical_project: &Path,
    project: &Project,
    copy_docs: &BTreeMap<String, String>,
    inputs: &[ChatAttachmentInput],
) -> Result<Vec<ResolvedChatAttachment>, DaemonError> {
    if inputs.len() > MAX_ATTACHMENTS_PER_PROMPT {
        return Err(DaemonError::Acp(AcpError::AttachmentRejected {
            reason: format!(
                "prompt has {} attachments, exceeding maximum of {MAX_ATTACHMENTS_PER_PROMPT}",
                inputs.len()
            ),
        }));
    }

    let mut resolved = Vec::with_capacity(inputs.len());
    for input in inputs {
        match input {
            ChatAttachmentInput::LocalFile { path } => {
                let path = PathBuf::from(path);
                validate_no_traversal(&path)?;
                let metadata = std::fs::symlink_metadata(&path).map_err(|source| {
                    DaemonError::Acp(AcpError::Io {
                        path: path.clone(),
                        source,
                    })
                })?;
                if metadata.file_type().is_symlink() {
                    return Err(DaemonError::Acp(AcpError::AttachmentRejected {
                        reason: "attachment paths must not be symlinks".to_string(),
                    }));
                }
                if !metadata.file_type().is_file() {
                    return Err(DaemonError::Acp(AcpError::NotAFile { path }));
                }
                resolved.push(ResolvedChatAttachment::File {
                    path,
                    source_kind: AttachmentSourceKind::LocalFile,
                    asset_id: None,
                    doc_id: None,
                    display_path: None,
                });
            }
            ChatAttachmentInput::ProjectSmartMedia { asset_id } => {
                let Some(media) = project.media.get(asset_id) else {
                    return Err(DaemonError::Media(MediaError::MediaNotFound {
                        media_id: asset_id.clone(),
                    }));
                };
                let path = resolve_smart_media_path(canonical_project, media)?;
                resolved.push(ResolvedChatAttachment::File {
                    path,
                    source_kind: AttachmentSourceKind::ProjectSmartMedia,
                    asset_id: Some(media.id.clone()),
                    doc_id: None,
                    display_path: Some(media.asset_path.clone()),
                });
            }
            ChatAttachmentInput::ProjectCopyDoc { doc_id } => {
                let Some(doc) = project
                    .deliverables
                    .values()
                    .flat_map(|deliverable| deliverable.copy_docs.iter())
                    .find(|doc| doc.id == *doc_id)
                else {
                    return Err(DaemonError::CopyDocNotFound {
                        target: doc_id.clone(),
                    });
                };
                let rel_path = validate_copy_doc_path(&doc.path)?;
                let resolved_path = resolve_copy_doc_path(canonical_project, &rel_path)?;
                let Some(content) = copy_docs.get(&rel_path).cloned() else {
                    return Err(DaemonError::CopyDocNotFound {
                        target: doc_id.clone(),
                    });
                };
                validate_copy_doc_content(&content)?;
                let uri = path_to_file_uri(&resolved_path)?;
                let name = resolved_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| doc.title.clone());
                resolved.push(ResolvedChatAttachment::Text {
                    name,
                    uri,
                    mime_type: "text/markdown".to_string(),
                    text: content,
                    source_kind: AttachmentSourceKind::ProjectCopyDoc,
                    doc_id: Some(doc.id.clone()),
                    display_path: Some(rel_path),
                });
            }
        }
    }
    Ok(resolved)
}

fn resolve_attachments_from_disk(
    canonical_project: &Path,
    inputs: &[ChatAttachmentInput],
) -> Result<Vec<ResolvedChatAttachment>, DaemonError> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let (_, project) = load_project_dir(canonical_project)?;
    let copy_docs = read_copy_docs(canonical_project)?;
    resolve_chat_attachments(canonical_project, &project, &copy_docs, inputs)
}

fn build_prompt_blocks(
    session: &AcpSession,
    prompt: &str,
    resolved_attachments: &[ResolvedChatAttachment],
) -> Result<(Vec<PromptContentBlock>, Vec<ChatAttachmentRecord>), DaemonError> {
    let caps = session.initialize_result().prompt_capabilities;
    let max_outbound_prompt_bytes = session.limits().max_outbound_prompt_bytes;

    // Preflight cumulative encoded size before reading or base64-encoding any attachment so an
    // oversized prompt fails fast with MessageTooLarge (HTTP 413) without large transient heap.
    let mut estimated_bytes = 256usize;
    if !prompt.trim().is_empty() {
        estimated_bytes = estimated_bytes
            .saturating_add(prompt.len())
            .saturating_add(32);
    }
    for attachment in resolved_attachments {
        let estimated_attachment = match attachment {
            ResolvedChatAttachment::File { path, .. } => {
                let metadata = std::fs::symlink_metadata(path).map_err(|source| {
                    DaemonError::Acp(AcpError::Io {
                        path: path.clone(),
                        source,
                    })
                })?;
                if metadata.file_type().is_file() {
                    estimate_file_attachment_wire_bytes(path, metadata.len(), &caps)?
                } else {
                    // Let the encoder report the detailed symlink/directory rejection.
                    0
                }
            }
            ResolvedChatAttachment::Text {
                name,
                uri,
                mime_type,
                text,
                ..
            } => estimate_text_attachment_wire_bytes(name, uri, mime_type, text.len(), &caps)?,
        };
        estimated_bytes = estimated_bytes.saturating_add(estimated_attachment);
        if estimated_bytes > max_outbound_prompt_bytes {
            return Err(DaemonError::Acp(AcpError::MessageTooLarge {
                actual: estimated_bytes,
                max: max_outbound_prompt_bytes,
            }));
        }
    }
    if estimated_bytes > max_outbound_prompt_bytes {
        return Err(DaemonError::Acp(AcpError::MessageTooLarge {
            actual: estimated_bytes,
            max: max_outbound_prompt_bytes,
        }));
    }

    let mut blocks = Vec::with_capacity(resolved_attachments.len().saturating_add(1));
    if !prompt.trim().is_empty() {
        blocks.push(PromptContentBlock::Text {
            text: prompt.to_string(),
        });
    }
    let mut records = Vec::with_capacity(resolved_attachments.len());
    for attachment in resolved_attachments {
        match attachment {
            ResolvedChatAttachment::File {
                path,
                source_kind,
                asset_id,
                doc_id,
                display_path,
            } => {
                let (block, mut record) = encode_attachment_from_path(
                    path,
                    *source_kind,
                    &caps,
                    asset_id.clone(),
                    display_path.clone(),
                )?;
                record.doc_id = doc_id.clone();
                blocks.push(block);
                records.push(record);
            }
            ResolvedChatAttachment::Text {
                name,
                uri,
                mime_type,
                text,
                source_kind,
                doc_id,
                display_path,
            } => {
                let (block, record) = encode_text_attachment(
                    name,
                    uri,
                    mime_type,
                    text,
                    *source_kind,
                    &caps,
                    doc_id.clone(),
                    display_path.clone(),
                )?;
                blocks.push(block);
                records.push(record);
            }
        }
    }
    Ok((blocks, records))
}

enum AutoApproveOutcome {
    Ask,
    Approved,
    Failed(AcpError),
}

/// Cautious fallback `AutoApprove` only applies when the agent advertises no ACP modes and the
/// thread policy is `AutoApprove`. It selects the first allow option unless a refusal option was
/// listed first or no allow option exists, in which case the person must still be asked.
async fn try_cautious_auto_approve(
    runtime: &ActiveThreadRuntime,
    store: &ChatStore,
    session: &AcpSession,
    thread_id: &str,
    request: &PermissionRequest,
) -> AutoApproveOutcome {
    let preferences = load_thread_preferences(runtime, store, thread_id).await;
    if preferences.fallback_permission_policy != FallbackPermissionPolicy::AutoApprove {
        return AutoApproveOutcome::Ask;
    }
    let config = session.session_config().await;
    if config.mode_option().is_some() {
        return AutoApproveOutcome::Ask;
    }
    let Some(first) = request.options.first() else {
        return AutoApproveOutcome::Ask;
    };
    let option_id = match first.kind {
        PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways => {
            first.option_id.as_str()
        }
        PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways => {
            return AutoApproveOutcome::Ask;
        }
    };
    match session
        .respond_permission(
            &request.request_id,
            &PermissionDecision::Selected {
                option_id: option_id.to_string(),
            },
        )
        .await
    {
        Ok(()) => AutoApproveOutcome::Approved,
        Err(err) => AutoApproveOutcome::Failed(err),
    }
}

async fn sync_preferences_from_session_config(
    runtime: &ActiveThreadRuntime,
    store: &ChatStore,
    thread_id: &str,
    config: &SessionConfigState,
) -> ChatThreadPreferences {
    let _store_guard = runtime.store_lock.lock().await;
    let Ok(mut thread) = store.load_thread(thread_id) else {
        return ChatThreadPreferences::default();
    };
    thread.preferences.model_id = config
        .model_option()
        .map(|option| option.current_value.clone())
        .filter(|value| !value.is_empty());
    thread.preferences.effort_id = config
        .effort_option()
        .map(|option| option.current_value.clone())
        .filter(|value| !value.is_empty());
    thread.preferences.mode_id = config
        .mode_option()
        .map(|option| option.current_value.clone())
        .filter(|value| !value.is_empty());
    thread.updated_at = now_rfc3339();
    let _ = store.save_thread(&thread);
    thread.preferences
}

/// Loads a thread as it is right now: with the running turn as streamed so far, together with the
/// sequence of the last event in it, with a turn that could not be saved, and with turns that a
/// dead daemon left running ended.
async fn load_current_thread(
    runtime: &ActiveThreadRuntime,
    store: &ChatStore,
    thread_id: &str,
) -> Result<(ChatThread, Option<u64>), AcpError> {
    let _store_guard = runtime.store_lock.lock().await;
    let mut thread = store.load_thread(thread_id)?;
    {
        let mut unsaved = runtime.unsaved_turn.lock().await;
        if let Some(turn) = unsaved.take() {
            *unsaved = turn.save_into(store, &mut thread);
        }
    }
    let live = runtime.live_turn.snapshot();
    let live_turn_id = live.as_ref().map(|(turn, _)| turn.turn_id.as_str());
    let ended = end_abandoned_turns(&mut thread, live_turn_id);
    if !ended.is_empty() {
        save_reconciled_thread(store, &thread, &ended);
    }
    let live_sequence = live.map(|(turn, sequence)| {
        upsert_turn(&mut thread, turn);
        sequence
    });
    Ok((thread, live_sequence))
}

/// Saves a thread whose turns at `ended` were abandoned and are now ended. When that cannot be
/// done the caller still has the thread, and the next read tries again.
fn save_reconciled_thread(store: &ChatStore, thread: &ChatThread, ended: &[usize]) {
    let saved = match store.save_thread(thread) {
        Err(AcpError::FileTooLarge { .. }) => {
            // `failed` alone is shorter than `running`, so this always fits. The text stays.
            let mut compact = thread.clone();
            for idx in ended {
                if let Some(turn) = compact.turns.get_mut(*idx) {
                    turn.stop_reason = None;
                    turn.error = None;
                    turn.completed_at = None;
                }
            }
            store.save_thread(&compact)
        }
        other => other,
    };
    if let Err(err) = saved {
        eprintln!(
            "zondad error: failed to save interrupted turns of thread `{}`: {err}",
            thread.id
        );
    }
}

fn progress_pause(chat_file_bytes: u64) -> Duration {
    let millis = chat_file_bytes.saturating_mul(1000) / PROGRESS_BYTES_PER_SEC;
    PROGRESS_SAVE_PAUSE.max(Duration::from_millis(millis))
}

/// Writes the running turn, as streamed so far, to the chat file. Returns the file's size.
async fn save_progress(
    runtime: &ActiveThreadRuntime,
    stream: &TurnStream,
) -> Result<u64, AcpError> {
    // The write goes on when the turn is aborted, so it keeps the lock until it is done.
    let store_guard = Arc::clone(&runtime.store_lock).lock_owned().await;
    let Some(turn) = runtime.live_turn.checkpoint() else {
        return Ok(0);
    };
    let stream = stream.clone();
    let write = move || {
        let _store_guard = store_guard;
        let mut thread = stream.store.load_thread(&stream.thread_id)?;
        upsert_turn(&mut thread, turn);
        thread.updated_at = now_rfc3339();
        let path = stream.store.save_thread(&thread)?;
        std::fs::metadata(&path)
            .map(|meta| meta.len())
            .map_err(|source| AcpError::Io { path, source })
    };
    match tokio::task::spawn_blocking(write).await {
        Ok(saved) => saved,
        Err(err) => Err(AcpError::Io {
            path: PathBuf::new(),
            source: std::io::Error::other(err),
        }),
    }
}

/// Ends the running turn that `take` takes and saves it, as `end` unless the agent had already
/// ended it. `None` means somebody else did so first.
async fn end_live_turn(
    runtime: &ActiveThreadRuntime,
    take: impl FnOnce(&LiveTurnSlot) -> Option<LiveTurn>,
    end: TurnEnd,
) -> Option<EndedTurn> {
    let _store_guard = runtime.store_lock.lock().await;
    let mut ended = take(&runtime.live_turn)?.save_ended(end);
    if let Some(turn) = ended.unsaved.take() {
        *runtime.unsaved_turn.lock().await = Some(turn);
    }
    Some(ended)
}

async fn teardown_runtime(runtime: &ActiveThreadRuntime) {
    let _teardown_guard = runtime.teardown_lock.lock().await;
    runtime.set_mcp_token(None);
    let in_flight = {
        let mut guard = runtime.in_flight.lock().await;
        guard.take()
    };
    let mut unfinished = None;
    if let Some(active) = in_flight {
        let _ = active.session.cancel().await;
        let _ = active.session.shutdown().await;
        let mut task = active.task;
        if tokio::time::timeout(CLOSE_TASK_GRACE, &mut task)
            .await
            .is_err()
        {
            unfinished = Some(task);
        }
    }
    // Still there when the turn did not stop in time or had not really started. Nobody else will
    // save it now.
    let cancelled = TurnEnd::stopped(StopReason::Cancelled);
    if let Some(ended) = end_live_turn(runtime, LiveTurnSlot::take_any, cancelled).await {
        ended.announce();
    }
    if let Some(task) = unfinished {
        task.abort();
        let _ = task.await;
    }

    {
        let mut mut_guard = runtime.turn_mutation.lock().await;
        *mut_guard = None;
    }

    if let Some(session) = runtime.take_session().await {
        let _ = session.shutdown().await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_turn_stream(
    runtime: Arc<ActiveThreadRuntime>,
    session: Arc<AcpSession>,
    stream: TurnStream,
    canonical_project: PathBuf,
    mut save_pause: Duration,
    mut handle: zonda_acp::PromptTurnHandle,
    external_mcp_secrets: Vec<String>,
    post_turn_snapshot: Option<PostTurnSnapshotCallback>,
) {
    let TurnStream {
        store,
        project_dir,
        thread_id,
        turn_id,
        ws_tx,
    } = &stream;
    let mut next_save = tokio::time::Instant::now() + save_pause;
    // The attachments are not in the file yet.
    let mut has_unsaved = runtime
        .live_turn
        .with(turn_id, |live| !live.turn.attachments.is_empty())
        .unwrap_or(false);
    let mut save_failed = false;

    let end = loop {
        let item = tokio::select! {
            biased;
            () = tokio::time::sleep_until(next_save), if has_unsaved => {
                match save_progress(&runtime, &stream).await {
                    Ok(bytes) => {
                        save_pause = progress_pause(bytes);
                        has_unsaved = false;
                    }
                    Err(err) => {
                        if !save_failed {
                            eprintln!(
                                "zondad error: failed to save progress of thread `{thread_id}`: {err}"
                            );
                        }
                        save_failed = true;
                    }
                }
                next_save = tokio::time::Instant::now() + save_pause;
                continue;
            }
            item = handle.next_item() => item,
        };
        let event = match item {
            Some(Ok(TurnItem::Permission(mut request))) => {
                // Agents may leave the title out of the question; the step they announced for
                // the same tool call carries it.
                if request.title.is_none() {
                    request.title = runtime
                        .live_turn
                        .with(turn_id, |live| {
                            live.step(&request.tool_call_id)
                                .map(|step| step.title.clone())
                        })
                        .flatten();
                }
                match try_cautious_auto_approve(
                    runtime.as_ref(),
                    store,
                    session.as_ref(),
                    thread_id,
                    &request,
                )
                .await
                {
                    AutoApproveOutcome::Approved => continue,
                    AutoApproveOutcome::Failed(err) => break TurnEnd::failed(err.to_string()),
                    AutoApproveOutcome::Ask => {}
                }
                scrub_permission_request_secrets(&mut request, &external_mcp_secrets);
                let _ = ws_tx.send(WsServerMessage::PermissionRequest {
                    project_dir: project_dir.clone(),
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    request,
                });
                continue;
            }
            Some(Ok(TurnItem::Event(event))) => event,
            Some(Err(err)) => break TurnEnd::failed(err.to_string()),
            None => {
                break TurnEnd::failed("ACP session closed before turn completion".to_string());
            }
        };
        match event {
            AgentEvent::MessageChunk { .. }
            | AgentEvent::ThoughtChunk { .. }
            | AgentEvent::ToolCall(_)
            | AgentEvent::ToolCallUpdate(_) => {
                match runtime.live_turn.with(turn_id, |live| live.record(event)) {
                    Some(Ok(())) => has_unsaved = true,
                    Some(Err(reason)) => break TurnEnd::failed(reason),
                    // Closing the chat ended the turn.
                    None => return,
                }
            }
            AgentEvent::ConfigOptionsUpdated { .. } | AgentEvent::CurrentModeUpdated { .. } => {
                let mut session_config = session.session_config().await;
                scrub_session_config_secrets(&mut session_config, &external_mcp_secrets);
                let preferences = sync_preferences_from_session_config(
                    &runtime,
                    store,
                    thread_id,
                    &session_config,
                )
                .await;
                let prompt_capabilities = session.initialize_result().prompt_capabilities;
                runtime.live_turn.with(turn_id, |live| live.send(event));
                let _ = ws_tx.send(WsServerMessage::ChatSessionConfigUpdated {
                    project_dir: project_dir.clone(),
                    thread_id: thread_id.clone(),
                    session_config,
                    preferences,
                    prompt_capabilities,
                });
            }
            AgentEvent::TurnCompleted { stop_reason } => break TurnEnd::stopped(stop_reason),
            AgentEvent::TurnFailed { error } => break TurnEnd::failed(error),
        }
    };
    runtime
        .live_turn
        .with(turn_id, |live| live.end = Some(end.clone()));

    // If this AI turn performed at least one mutation via Zonda MCP, capture an automatic
    // post-turn Time Travel Snapshot in `.zonda/history.db` and compute its structured
    // TurnSnapshotLink + TurnDiffSummary BEFORE persisting the completed turn and broadcasting
    // the terminal WebSocket event so durable `.zonda/chats/` state includes the Turn Receipt.
    let mutation_info = {
        let mut mut_guard = runtime.turn_mutation.lock().await;
        if mut_guard.as_ref().is_some_and(|m| m.turn_id == *turn_id) {
            mut_guard
                .take()
                .filter(|m| m.mutation_count > 0)
                .map(|m| m.pre_turn_snapshot_id)
        } else {
            None
        }
    };
    let mut turn_receipt: Option<(TurnSnapshotLink, TurnDiffSummary)> = None;
    if let Some(pre_snap_id) = mutation_info
        && let Some(hook) = post_turn_snapshot
        && let Some((link, summary)) = hook(
            canonical_project.clone(),
            thread_id.clone(),
            turn_id.clone(),
            pre_snap_id,
        )
        .await
    {
        runtime.live_turn.with(turn_id, |live| {
            live.turn.snapshot_link = Some(link.clone());
            live.turn.diff_summary = Some(summary.clone());
        });
        turn_receipt = Some((link, summary));
    }

    // Persist the completed/cancelled/failed turn atomically BEFORE broadcasting the terminal
    // WebSocket event so subscribers observe durable `.zonda/chats/` state immediately.
    // Never silently drop a save error: fall back to a compact truncated Failed turn so the
    // thread never remains stuck with a permanent `Running` turn on disk.
    let Some(ended) = end_live_turn(&runtime, |slot| slot.take(turn_id), end).await else {
        return;
    };
    if !ended.is_saved {
        turn_receipt = None;
    }

    if ended.end.is_failure() {
        let is_current = runtime
            .acp()
            .as_ref()
            .is_some_and(|existing| Arc::ptr_eq(existing, &session));
        if is_current && let Some(broken) = runtime.take_session().await {
            let _ = broken.shutdown().await;
        }
    }

    // Clear in-flight state BEFORE sending terminal WS frame so immediate follow-up turns succeed.
    {
        let mut guard = runtime.in_flight.lock().await;
        if guard.as_ref().is_some_and(|t| t.turn_id == *turn_id) {
            *guard = None;
        }
    }

    if let Some((snapshot_link, diff_summary)) = turn_receipt {
        let _ = ws_tx.send(WsServerMessage::TurnReceiptUpdated {
            project_dir: project_dir.clone(),
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            snapshot_link,
            diff_summary: Box::new(diff_summary),
        });
    }
    ended.announce();
}

async fn runtime_has_active_turn(runtime: &ActiveThreadRuntime) -> bool {
    let starting = runtime.turn_start_lock.try_lock().is_err();
    if starting {
        return true;
    }
    if runtime.turn_mutation.lock().await.is_some() {
        return true;
    }
    let guard = runtime.in_flight.lock().await;
    guard.as_ref().is_some_and(|t| !t.task.is_finished())
}

/// Saves a turn that ended. When it does not fit into the chat file it is saved as failed, with as
/// little taken away as possible: its text and steps go only when nothing else helps. Returns why
/// the turn was not saved whole.
pub(crate) fn persist_terminal_turn(
    store: &ChatStore,
    thread_id: &str,
    mut turn: ChatTurn,
    external_mcp_secrets: &[String],
) -> Option<String> {
    let mut persisted = match store.load_thread(thread_id) {
        Ok(thread) => thread,
        Err(load_err) => {
            return Some(format!(
                "failed to reload chat thread for terminal save: {load_err}"
            ));
        }
    };
    scrub_turn_secrets(&mut turn, external_mcp_secrets);
    upsert_turn(&mut persisted, turn.clone());
    persisted.updated_at = now_rfc3339();
    let save_err = store.save_thread(&persisted).err()?;
    let reason = format!("failed to persist turn output: {save_err}");
    if !matches!(save_err, AcpError::FileTooLarge { .. }) {
        // Never compact or prune historical turns on non-size errors (e.g. ENOSPC, EACCES,
        // read-only filesystem, or validation errors).
        eprintln!(
            "zondad error: failed to persist terminal turn for thread `{thread_id}`: {save_err}"
        );
        return Some(reason);
    }

    turn.status = TurnStatus::Failed;
    turn.stop_reason = Some(StopReason::Error);
    turn.error = Some(reason.clone());
    turn.completed_at.get_or_insert_with(now_rfc3339);
    let shrink_steps: [fn(&mut ChatTurn); 5] = [
        // Never leave a stale Turn Receipt on a failed turn whose receipt broadcast is suppressed.
        |turn| {
            turn.snapshot_link = None;
            turn.diff_summary = None;
        },
        |turn| turn.error = Some("turn output exceeded chat file size limit".to_string()),
        |turn| {
            turn.assistant_text.clear();
            turn.thought_text = None;
            turn.steps.clear();
        },
        |turn| {
            turn.attachments.clear();
            truncate_utf8_in_place(&mut turn.prompt, 128);
        },
        // Strictly smaller than the saved Running turn, because `failed` is shorter than
        // `running`, so this always fits and every earlier turn stays intact.
        |turn| {
            turn.prompt.clear();
            turn.error = None;
            turn.stop_reason = None;
            turn.completed_at = None;
        },
    ];
    let mut last_err = save_err;
    for shrink in shrink_steps {
        shrink(&mut turn);
        upsert_turn(&mut persisted, turn.clone());
        match store.save_thread(&persisted) {
            Ok(_) => return Some(reason),
            Err(err @ AcpError::FileTooLarge { .. }) => last_err = err,
            Err(err) => {
                last_err = err;
                break;
            }
        }
    }
    eprintln!(
        "zondad error: failed to persist fallback failed turn for thread `{thread_id}`: {last_err}"
    );
    Some(format!("{reason} (fallback persistence failed: {last_err})"))
}

pub(crate) fn upsert_turn(thread: &mut ChatThread, turn: ChatTurn) {
    if let Some(slot) = thread.turns.iter_mut().find(|t| t.turn_id == turn.turn_id) {
        *slot = turn;
    } else {
        thread.turns.push(turn);
    }
}

pub(crate) fn json_value_byte_cost<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len())
}

/// What a step or attachment list of a turn adds to the chat file, where each of its lines is
/// indented further than on its own.
pub(crate) fn json_pretty_byte_cost<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    const INDENT: usize = 10;
    serde_json::to_string_pretty(value).map_or(0, |s| {
        let lines = s.lines().count();
        s.len().saturating_add(lines.saturating_mul(INDENT))
    })
}

fn truncate_utf8_in_place(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    s.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_acp::ToolCallStatus;
    use serde_json::json;
    use zonda_acp::{ChatParseLimits, EntityDiffIds};

    #[test]
    fn progress_is_saved_less_often_the_longer_the_chat_file_is() {
        assert_eq!(progress_pause(0), Duration::from_millis(500));
        assert_eq!(progress_pause(100 * 1024), Duration::from_millis(500));
        let full = DEFAULT_MAX_CHAT_FILE_BYTES as u64;
        assert_eq!(progress_pause(full), Duration::from_secs(4));
    }

    /// A chat can be cut off so close to the size limit that the reason does not fit any more.
    #[test]
    fn an_abandoned_turn_in_a_full_chat_file_is_saved_ended_with_its_text() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let turn = |id: &str, status, text: &str, error: Option<&str>| ChatTurn {
            turn_id: id.to_string(),
            turn_index: 1,
            prompt: "go".to_string(),
            attachments: Vec::new(),
            status,
            stop_reason: None,
            assistant_text: text.to_string(),
            thought_text: None,
            steps: Vec::new(),
            error: error.map(str::to_string),
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: None,
        };
        let mut thread = ChatThread::new(
            "thread-full".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("Full".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        thread.turns = vec![
            turn("turn-1", TurnStatus::Failed, "First.", Some("agent exited")),
            turn("turn-2", TurnStatus::Running, "Every word counts ✓.", None),
        ];
        let probe = ChatStore::new(tmp.path()).expect("probe store");
        let path = probe.save_thread(&thread).expect("seed");
        let limits = ChatParseLimits {
            max_bytes: std::fs::metadata(path).expect("meta").len() as usize,
            ..ChatParseLimits::default()
        };
        let store = ChatStore::with_limits(tmp.path(), limits).expect("store");

        let ended = end_abandoned_turns(&mut thread, None);
        assert_eq!(ended, [1]);
        save_reconciled_thread(&store, &thread, &ended);

        let saved = store.load_thread("thread-full").expect("reload").turns;
        assert_eq!(saved[0].error.as_deref(), Some("agent exited"));
        assert_eq!(saved[1].status, TurnStatus::Failed);
        assert_eq!(saved[1].assistant_text, "Every word counts ✓.");
    }

    #[test]
    fn persist_terminal_turn_clears_oversized_diff_summary_on_fallback_and_reports_error() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let limits = ChatParseLimits {
            max_bytes: 2048,
            ..ChatParseLimits::default()
        };
        let store = ChatStore::with_limits(tmp.path(), limits).expect("store");
        let mut thread = ChatThread::new(
            "thread-fallback".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("Fallback".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        let running_turn = ChatTurn {
            turn_id: "turn-big".to_string(),
            turn_index: 1,
            prompt: "edit many layers".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Running,
            stop_reason: None,
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: None,
        };
        thread.turns.push(running_turn.clone());
        store.save_thread(&thread).expect("seed running turn");

        let mut oversized_turn = running_turn;
        oversized_turn.status = TurnStatus::Completed;
        oversized_turn.stop_reason = Some(StopReason::EndTurn);
        oversized_turn.snapshot_link = Some(TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        });
        oversized_turn.diff_summary = Some(TurnDiffSummary {
            layers: EntityDiffIds {
                added: (0..250).map(|i| format!("layer-{i:04}")).collect(),
                modified: Vec::new(),
                removed: Vec::new(),
            },
            ..TurnDiffSummary::default()
        });

        let persist_err = persist_terminal_turn(&store, "thread-fallback", oversized_turn, &[]);
        assert!(
            persist_err.is_some(),
            "oversized turn must report persist_error so TurnReceiptUpdated is suppressed"
        );

        let reloaded = store
            .load_thread("thread-fallback")
            .expect("fallback failed turn must persist within byte cap");
        let saved = &reloaded.turns[0];
        assert_eq!(saved.status, TurnStatus::Failed);
        assert_eq!(
            saved.snapshot_link, None,
            "fallback failed turn must clear snapshot_link so a suppressed receipt cannot resurrect"
        );
        assert_eq!(
            saved.diff_summary, None,
            "emergency fallback must clear unbounded diff_summary so Failed turn fits"
        );
    }

    #[test]
    fn persist_terminal_turn_clears_snapshot_link_with_two_byte_prompt_near_ceiling() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let probe_store = ChatStore::new(tmp.path()).expect("probe store");
        let mut thread = ChatThread::new(
            "thread-tight-ceiling".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("Ceiling".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        let running_turn = ChatTurn {
            turn_id: "turn-short".to_string(),
            turn_index: 1,
            prompt: "hi".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Running,
            stop_reason: None,
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: None,
        };
        thread.turns.push(running_turn.clone());
        probe_store.save_thread(&thread).expect("seed running turn");

        // Measure the exact serialized size of the compact failed turn (without snapshot_link /
        // diff_summary) and set `max_bytes` tightly above it so:
        // 1) The completed turn with `snapshot_link` + `diff_summary` exceeds `max_bytes`,
        // 2) The first fallback with the long verbose `save_err` string also exceeds `max_bytes`,
        // 3) The second fallback (compact error, cleared snapshot_link/diff_summary) succeeds even
        //    though the 2-byte prompt `"hi"` cannot be shortened!
        let mut compact_probe = thread.clone();
        compact_probe.turns[0].status = TurnStatus::Failed;
        compact_probe.turns[0].stop_reason = Some(StopReason::Error);
        compact_probe.turns[0].error =
            Some("turn output exceeded chat file size limit".to_string());
        compact_probe.turns[0].completed_at = Some("2026-12-20T00:00:05Z".to_string());
        let compact_bytes = serde_json::to_string_pretty(&compact_probe)
            .expect("serialize probe")
            .len()
            + 1;
        let tight_limit = compact_bytes + 32;

        let store = ChatStore::with_limits(
            tmp.path(),
            ChatParseLimits {
                max_bytes: tight_limit,
                ..ChatParseLimits::default()
            },
        )
        .expect("tight store");

        let mut completed_turn = running_turn;
        completed_turn.status = TurnStatus::Completed;
        completed_turn.stop_reason = Some(StopReason::EndTurn);
        completed_turn.snapshot_link = Some(TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        });
        completed_turn.diff_summary = Some(TurnDiffSummary {
            layers: EntityDiffIds {
                added: vec!["layer-1".to_string(), "layer-2".to_string()],
                modified: Vec::new(),
                removed: Vec::new(),
            },
            ..TurnDiffSummary::default()
        });

        let persist_err =
            persist_terminal_turn(&store, "thread-tight-ceiling", completed_turn, &[]);
        assert!(
            persist_err.is_some(),
            "oversized turn must report persist_error"
        );

        let reloaded = store
            .load_thread("thread-tight-ceiling")
            .expect("second fallback failed turn must persist within tight ceiling");
        let saved = &reloaded.turns[0];
        assert_eq!(saved.status, TurnStatus::Failed);
        assert_eq!(saved.prompt, "hi");
        assert_eq!(saved.snapshot_link, None);
        assert_eq!(saved.diff_summary, None);
        assert_eq!(
            saved.error.as_deref(),
            Some("turn output exceeded chat file size limit")
        );
    }

    #[test]
    fn scrub_string_secrets_is_single_pass_and_never_corrupts_redacted_marker() {
        let secrets = vec![
            "super-secret-token".to_string(),
            "ED".to_string(),
            "ACT".to_string(),
            "E".to_string(),
        ];
        let mut text = "header=super-secret-token tail=ED-ok".to_string();
        scrub_string_secrets(&mut text, &secrets);
        assert_eq!(text, "header=[REDACTED] tail=[REDACTED]-ok");
    }

    #[test]
    fn only_what_may_become_a_secret_is_held_back() {
        let secrets = ["token-abcd", "abcd-more-of-it", "k9"].map(str::to_string);
        for (text, kept) in [
            ("The token-ab", "The "),
            // Half of a short secret counts, the first letters of a long one do not.
            ("Press k", "Press "),
            ("Not yet abc", "Not yet abc"),
            ("The token-abx", "The token-abx"),
            // The whole of one secret and the start of the next.
            ("The token-abcd", "The "),
            ("é", "é"),
        ] {
            let mut held = text.to_string();
            hold_back_partial_secret(&mut held, &secrets);
            assert_eq!(held, kept, "{text}");
        }
    }

    #[test]
    fn scrub_json_value_secrets_redacts_object_keys_and_nested_values() {
        let secrets = vec!["tok-999".to_string()];
        let mut val = json!({
            "key-tok-999": ["ok", "bearer tok-999"],
            "nested": {
                "tok-999": "clean"
            }
        });
        scrub_json_value_secrets(&mut val, &secrets);
        let serialized = serde_json::to_string(&val).expect("serialize");
        assert!(!serialized.contains("tok-999"));
        assert!(val.get("key-[REDACTED]").is_some());
        assert!(val["nested"].get("[REDACTED]").is_some());
    }

    #[test]
    fn scrub_turn_and_non_message_events_redact_tool_metadata_and_errors() {
        let secrets = vec!["api-secret-xyz".to_string()];
        let mut turn = ChatTurn {
            turn_id: "t1".to_string(),
            turn_index: 0,
            prompt: "hello".to_string(),
            attachments: Vec::new(),
            assistant_text: "echo api-secret-xyz".to_string(),
            thought_text: Some("thinking api-secret-xyz".to_string()),
            status: TurnStatus::Failed,
            stop_reason: Some(StopReason::Error),
            error: Some("failed with api-secret-xyz".to_string()),
            steps: vec![ToolCallRecord {
                tool_call_id: "call-api-secret-xyz".to_string(),
                title: "title api-secret-xyz".to_string(),
                kind: Some("kind-api-secret-xyz".to_string()),
                status: ToolCallStatus::Failed,
                raw_input: Some(json!({"api-secret-xyz": "api-secret-xyz"})),
                raw_output: Some(json!({"out": "api-secret-xyz"})),
                text_offset: None,
            }],
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: Some("2026-12-20T00:00:01Z".to_string()),
            snapshot_link: None,
            diff_summary: None,
        };
        scrub_turn_secrets(&mut turn, &secrets);
        let dumped = serde_json::to_string(&turn).expect("serialize turn");
        assert!(!dumped.contains("api-secret-xyz"));
        assert_eq!(turn.steps[0].tool_call_id, "call-[REDACTED]");
        assert_eq!(turn.steps[0].kind.as_deref(), Some("kind-[REDACTED]"));

        let failed = scrub_non_message_agent_event(
            AgentEvent::TurnFailed {
                error: "err api-secret-xyz".to_string(),
            },
            &secrets,
        );
        match failed {
            AgentEvent::TurnFailed { error } => assert_eq!(error, "err [REDACTED]"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn scrub_permission_request_secrets_redacts_metadata_while_preserving_ids() {
        let secrets = vec!["api-secret-xyz".to_string()];
        let mut request = zonda_acp::PermissionRequest {
            request_id: "req-api-secret-xyz".to_string(),
            tool_call_id: "call-api-secret-xyz".to_string(),
            title: Some("Fetch https://api.example?token=api-secret-xyz".to_string()),
            kind: Some("http-api-secret-xyz".to_string()),
            options: vec![
                zonda_acp::PermissionOption {
                    option_id: "opt-allow-api-secret-xyz".to_string(),
                    name: "Allow once for api-secret-xyz".to_string(),
                    kind: zonda_acp::PermissionOptionKind::AllowOnce,
                },
                zonda_acp::PermissionOption {
                    option_id: "opt-reject".to_string(),
                    name: "Reject".to_string(),
                    kind: zonda_acp::PermissionOptionKind::RejectOnce,
                },
            ],
        };

        scrub_permission_request_secrets(&mut request, &secrets);

        assert_eq!(request.request_id, "req-api-secret-xyz");
        assert_eq!(request.tool_call_id, "call-[REDACTED]");
        assert_eq!(
            request.title.as_deref(),
            Some("Fetch https://api.example?token=[REDACTED]")
        );
        assert_eq!(request.kind.as_deref(), Some("http-[REDACTED]"));
        assert_eq!(request.options[0].option_id, "opt-allow-api-secret-xyz");
        assert_eq!(request.options[0].name, "Allow once for [REDACTED]");
        assert_eq!(request.options[1].option_id, "opt-reject");
        assert_eq!(request.options[1].name, "Reject");
    }

    #[test]
    fn scrub_string_secrets_handles_large_repeated_input_with_many_secrets_linearly() {
        let mut secrets: Vec<String> = (0..48)
            .map(|i| format!("absent-secret-token-{i:02}-xxxxxxxx"))
            .collect();
        secrets.push("secret-alpha-1234".to_string());
        secrets.push("secret-alpha-1234-extended".to_string());
        secrets.push("secret-beta-5678".to_string());

        let chunk = "prefix secret-alpha-1234-extended mid secret-alpha-1234 tail secret-beta-5678\n";
        let expected_chunk = "prefix [REDACTED] mid [REDACTED] tail [REDACTED]\n";
        let repeats = 4_000usize;
        let mut text = chunk.repeat(repeats);
        let expected = expected_chunk.repeat(repeats);

        let started = std::time::Instant::now();
        scrub_string_secrets(&mut text, &secrets);
        let elapsed = started.elapsed();

        assert_eq!(text, expected);
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "scrub_string_secrets should finish near-linearly, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn has_active_turn_for_project_guards_turn_startup_and_armed_mutation() {
        let manager = ChatManager::new();
        let proj = PathBuf::from("/tmp/zonda-undo-turn-race-guard");
        let runtime = manager
            .get_or_insert_runtime(&proj, "thread-race", None)
            .await;

        assert!(
            !manager.has_active_turn_for_project(&proj).await,
            "idle runtime must not report active turn"
        );

        // Holding `turn_start_lock` simulates an in-progress `send_prompt` startup before
        // `in_flight` is spawned.
        let start_guard = runtime.turn_start_lock.lock().await;
        assert!(
            manager.has_active_turn_for_project(&proj).await,
            "turn_start_lock held during turn startup must report active turn"
        );
        drop(start_guard);
        assert!(!manager.has_active_turn_for_project(&proj).await);

        // Armed `turn_mutation` without `in_flight` populated must also report active turn.
        {
            let mut mut_guard = runtime.turn_mutation.lock().await;
            *mut_guard = Some(TurnMutationState {
                turn_id: "turn-starting".to_string(),
                pre_turn_snapshot_id: None,
                mutation_count: 0,
            });
        }
        assert!(
            manager.has_active_turn_for_project(&proj).await,
            "armed turn_mutation must report active turn so undo-turn returns 409"
        );
        {
            let mut mut_guard = runtime.turn_mutation.lock().await;
            *mut_guard = None;
        }
        assert!(!manager.has_active_turn_for_project(&proj).await);
    }

    #[tokio::test]
    async fn project_turn_gate_serializes_undo_turn_against_concurrent_send_prompt_startup() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let canonical = std::fs::canonicalize(tmp.path()).expect("canonical tempdir");
        let store = ChatStore::new(&canonical).expect("store");
        let thread = ChatThread::new(
            "thread-gate-race".to_string(),
            canonical.to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("Gate Race".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        store.save_thread(&thread).expect("seed thread");

        let manager = Arc::new(ChatManager::new());

        // Simulate `handle_chat_undo_turn` holding the per-project gate across its active-turn
        // check and `restore_snapshot`.
        let gate = manager.project_turn_gate(&canonical).await;
        let undo_guard = gate.lock().await;
        assert!(
            !manager.has_active_turn_for_project(&canonical).await,
            "idle project must pass active-turn check before restore_snapshot"
        );

        let (ws_tx, _) = broadcast::channel(8);
        let mgr_bg = Arc::clone(&manager);
        let proj_bg = canonical.clone();
        let prompt_task = tokio::spawn(async move {
            let req = ChatPromptRequest {
                project_dir: proj_bg.to_string_lossy().into_owned(),
                thread_id: "thread-gate-race".to_string(),
                prompt: "concurrent prompt while undo-turn restores".to_string(),
                profile: Some(AgentProfileKind::Mock),
                program: Some("/nonexistent-zonda-acp-binary-for-gate-test".to_string()),
                args: None,
                attachments: Vec::new(),
                workspace_context: None,
            };
            mgr_bg.send_prompt(&proj_bg, &req, ws_tx).await
        });

        // Yield while `undo_guard` is held: `send_prompt` must block on `project_turn_gate`
        // BEFORE persisting a Running turn, arming `turn_mutation`, or spawning ACP.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let during_undo = store.load_thread("thread-gate-race").expect("load thread");
        assert!(
            during_undo.turns.is_empty(),
            "send_prompt must not persist a Running turn while undo-turn holds project_turn_gate"
        );
        assert!(
            manager
                .active_turn_context(&canonical, "thread-gate-race")
                .await
                .is_none(),
            "send_prompt must not arm turn_mutation while undo-turn holds project_turn_gate"
        );

        // Release the undo-turn gate so `send_prompt` can proceed (and roll back on missing binary).
        drop(undo_guard);
        let prompt_res = prompt_task.await.expect("join prompt task");
        assert!(
            prompt_res.is_err(),
            "nonexistent ACP binary should fail cleanly after passing gate"
        );
        assert!(
            !manager.has_active_turn_for_project(&canonical).await,
            "rolled-back send_prompt must leave no active turn"
        );
    }

    #[test]
    fn persist_terminal_turn_fits_failed_state_at_4mib_minus_10_bytes_cap() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let store = ChatStore::new(tmp.path()).expect("default 4 MiB store");
        let mut thread = ChatThread::new(
            "thread-4mib-edge".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("4 MiB Edge".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");

        // Seed an earlier historical turn + a Running turn with a short prompt, then pad the
        // historical turn so the persisted thread sits literally 10 bytes below the 4 MiB cap
        // (`DEFAULT_MAX_CHAT_FILE_BYTES - 10`).
        let historical_turn = ChatTurn {
            turn_id: "turn-1".to_string(),
            turn_index: 1,
            prompt: "history".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Completed,
            stop_reason: Some(StopReason::EndTurn),
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: Some("2026-12-20T00:00:01Z".to_string()),
        };
        let running_turn = ChatTurn {
            turn_id: "turn-2".to_string(),
            turn_index: 2,
            prompt: "hi".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Running,
            stop_reason: None,
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:02Z".to_string(),
            completed_at: None,
        };
        thread.turns.push(historical_turn);
        thread.turns.push(running_turn.clone());

        let base_bytes = serde_json::to_string_pretty(&thread)
            .expect("serialize base")
            .len()
            + 1;
        let pad_len = DEFAULT_MAX_CHAT_FILE_BYTES - 10 - base_bytes;
        thread.turns[0].assistant_text = "x".repeat(pad_len);

        let exact_bytes = serde_json::to_string_pretty(&thread)
            .expect("serialize padded")
            .len()
            + 1;
        assert_eq!(exact_bytes, DEFAULT_MAX_CHAT_FILE_BYTES - 10);
        store
            .save_thread(&thread)
            .expect("seed Running turn at 4 MiB - 10 bytes");

        // Attempt to persist a completed turn with receipt/output that overflows 4 MiB.
        let mut oversized_turn = running_turn;
        oversized_turn.status = TurnStatus::Completed;
        oversized_turn.stop_reason = Some(StopReason::EndTurn);
        oversized_turn.assistant_text = "done".to_string();
        oversized_turn.completed_at = Some("2026-12-20T00:00:05Z".to_string());
        oversized_turn.snapshot_link = Some(TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        });

        let persist_err = persist_terminal_turn(&store, "thread-4mib-edge", oversized_turn, &[]);
        assert!(
            persist_err.is_some(),
            "overflowing turn must report persist_error"
        );

        let reloaded = store
            .load_thread("thread-4mib-edge")
            .expect("fallback failed turn must persist under 4 MiB without stranding Running");
        assert_eq!(
            reloaded.turns.len(),
            2,
            "shrinking to minimal Failed turn must preserve all historical turns without pruning"
        );
        assert_eq!(reloaded.turns[0].turn_id, "turn-1");
        let saved = reloaded
            .turns
            .iter()
            .find(|t| t.turn_id == "turn-2")
            .expect("turn-2 must still exist");
        assert_eq!(
            saved.status,
            TurnStatus::Failed,
            "Running turn saved within 10 bytes of 4 MiB cap must never be stranded as Running"
        );
        assert_eq!(saved.snapshot_link, None);
        assert_eq!(saved.diff_summary, None);
    }

    #[cfg(unix)]
    #[test]
    fn persist_terminal_turn_non_size_io_error_does_not_compact_or_prune_history() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let store = ChatStore::new(tmp.path()).expect("store");
        let mut thread = ChatThread::new(
            "thread-rofs".to_string(),
            tmp.path().to_string_lossy().into_owned(),
            AgentProfileKind::Mock,
            Some("ReadOnly".to_string()),
            "2026-12-20T00:00:00Z".to_string(),
        )
        .expect("new thread");
        let receipt_link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };
        thread.turns.push(ChatTurn {
            turn_id: "turn-history-1".to_string(),
            turn_index: 1,
            prompt: "important historical edit".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Completed,
            stop_reason: Some(StopReason::EndTurn),
            assistant_text: "Edited slide".to_string(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: Some(receipt_link.clone()),
            diff_summary: Some(TurnDiffSummary::default()),
            started_at: "2026-12-20T00:00:00Z".to_string(),
            completed_at: Some("2026-12-20T00:00:01Z".to_string()),
        });
        let running_turn = ChatTurn {
            turn_id: "turn-2".to_string(),
            turn_index: 2,
            prompt: "second turn".to_string(),
            attachments: Vec::new(),
            status: TurnStatus::Running,
            stop_reason: None,
            assistant_text: String::new(),
            thought_text: None,
            steps: Vec::new(),
            error: None,
            snapshot_link: None,
            diff_summary: None,
            started_at: "2026-12-20T00:00:02Z".to_string(),
            completed_at: None,
        };
        thread.turns.push(running_turn.clone());
        let saved_path = store.save_thread(&thread).expect("seed thread");
        let bytes_before = std::fs::read(&saved_path).expect("read seeded bytes");

        // Make `.zonda/chats` read-only (`0o555`) so `load_thread` succeeds while `save_thread`
        // fails with a non-`FileTooLarge` I/O error (`PermissionDenied`).
        let chats_dir = saved_path.parent().expect("chats dir").to_path_buf();
        std::fs::set_permissions(&chats_dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod chats dir read-only");

        let mut completed_turn = running_turn;
        completed_turn.status = TurnStatus::Completed;
        completed_turn.stop_reason = Some(StopReason::EndTurn);
        completed_turn.assistant_text = "done".to_string();
        completed_turn.completed_at = Some("2026-12-20T00:00:05Z".to_string());

        let persist_err = persist_terminal_turn(&store, "thread-rofs", completed_turn, &[]);

        // Restore writable permissions immediately so TempDir cleans up cleanly.
        std::fs::set_permissions(&chats_dir, std::fs::Permissions::from_mode(0o755))
            .expect("restore chats dir permissions");

        let err_msg = persist_err.expect("non-size save error must return persist_error");
        assert!(
            !err_msg.contains("fallback persistence failed"),
            "non-FileTooLarge error must return immediately without running compaction fallbacks: {err_msg}"
        );
        let bytes_after = std::fs::read(&saved_path).expect("read thread after failed save");
        assert_eq!(
            bytes_after, bytes_before,
            "on-disk thread file must remain untouched on non-FileTooLarge save error"
        );
        let reloaded = store.load_thread("thread-rofs").expect("reload thread");
        assert_eq!(reloaded.turns.len(), 2);
        assert_eq!(reloaded.turns[0].turn_id, "turn-history-1");
        assert_eq!(reloaded.turns[0].snapshot_link, Some(receipt_link));
    }

    #[tokio::test]
    async fn cleanup_idle_threads_and_shutdown_reap_orphan_project_turn_gates() {
        let manager = ChatManager::new();
        let proj = PathBuf::from("/tmp/zonda-orphan-gate-reap");

        // Acquire and drop a gate when the project has zero entries in `self.threads`.
        {
            let gate = manager.project_turn_gate(&proj).await;
            let _guard = gate.lock().await;
        }
        assert!(manager.project_turn_gates.lock().await.contains_key(&proj));

        manager.cleanup_idle_threads_for_project(&proj).await;
        assert!(
            !manager.project_turn_gates.lock().await.contains_key(&proj),
            "cleanup_idle_threads_for_project must reap unused project_turn_gates even when removable is empty"
        );

        let proj2 = PathBuf::from("/tmp/zonda-shutdown-gate-reap");
        let _ = manager.project_turn_gate(&proj2).await;
        assert!(manager.project_turn_gates.lock().await.contains_key(&proj2));
        manager.shutdown_all().await;
        assert!(
            manager.project_turn_gates.lock().await.is_empty(),
            "shutdown_all must clear project_turn_gates"
        );
    }

    #[tokio::test]
    async fn scrub_acp_error_secrets_redacts_startup_rpc_and_protocol_errors_in_api_responses() {
        let secret = "ext-mcp-super-secret-9412";
        let secrets = vec![secret.to_string()];

        let cases = vec![
            AcpError::RpcError {
                code: -32000,
                message: format!("session/new rejected header Authorization: Bearer {secret}"),
            },
            AcpError::AgentExited {
                program: PathBuf::from("mock-agent"),
                detail: format!("stderr leaked token={secret} while starting mcpServers"),
            },
            AcpError::Protocol {
                reason: format!("unexpected frame echoing {secret}"),
            },
        ];

        for raw_err in cases {
            let scrubbed = scrub_daemon_error_secrets(DaemonError::Acp(raw_err), &secrets);
            let display = scrubbed.to_string();
            assert!(
                !display.contains(secret),
                "scrubbed DaemonError must not contain secret: {display}"
            );
            assert!(
                display.contains(REDACTED_VALUE),
                "scrubbed DaemonError must contain redaction marker: {display}"
            );

            let response = axum::response::IntoResponse::into_response(
                crate::server::ApiError::from(scrubbed),
            );
            let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .expect("read ApiError response body");
            let json_body = String::from_utf8(bytes.to_vec()).expect("utf8 ApiError body");
            assert!(
                !json_body.contains(secret),
                "HTTP ApiError body must not leak External MCP secret: {json_body}"
            );
            assert!(
                json_body.contains(REDACTED_VALUE),
                "HTTP ApiError body must include redaction marker: {json_body}"
            );
        }
    }

    fn ensure_mock_acp_binary() -> PathBuf {
        static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        BIN.get_or_init(|| {
            if let Ok(found) = zonda_acp::find_mock_acp_binary() {
                return found;
            }
            let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
            let root = manifest_dir
                .parent()
                .and_then(Path::parent)
                .expect("crates/zondad sits two levels below workspace root");
            let status = std::process::Command::new("cargo")
                .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
                .current_dir(root)
                .status()
                .expect("build zonda-mock-acp");
            assert!(status.success(), "failed to build zonda-mock-acp");
            zonda_acp::find_mock_acp_binary().expect("find zonda-mock-acp")
        })
        .clone()
    }

    #[test]
    fn scrub_config_options_updated_and_session_config_redact_all_string_fields() {
        let secret = "figd_config_leak_7777";
        let secrets = vec![secret.to_string()];
        let config = SessionConfigState {
            options: vec![zonda_acp::SessionConfigOption {
                id: format!("opt-{secret}"),
                name: format!("Model {secret}"),
                description: Some(format!("Uses token {secret}")),
                category: SessionConfigCategory::Model,
                mechanism: zonda_acp::SessionConfigMechanism::ConfigOption,
                current_value: format!("val-{secret}"),
                options: vec![zonda_acp::SessionConfigChoice {
                    value: format!("val-{secret}"),
                    name: format!("Choice {secret}"),
                    description: Some(format!("Choice desc {secret}")),
                    group: Some(format!("Group {secret}")),
                }],
            }],
        };

        let scrubbed_event = scrub_non_message_agent_event(
            AgentEvent::ConfigOptionsUpdated {
                config: config.clone(),
            },
            &secrets,
        );
        let serialized_event = serde_json::to_string(&scrubbed_event).expect("serialize event");
        assert!(
            !serialized_event.contains(secret),
            "ConfigOptionsUpdated must scrub secret from all fields: {serialized_event}"
        );
        assert!(serialized_event.contains(REDACTED_VALUE));

        let scrubbed_mode = scrub_non_message_agent_event(
            AgentEvent::CurrentModeUpdated {
                mode_id: format!("mode-{secret}"),
            },
            &secrets,
        );
        match scrubbed_mode {
            AgentEvent::CurrentModeUpdated { mode_id } => {
                assert_eq!(mode_id, "mode-[REDACTED]");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let mut direct_config = config;
        scrub_session_config_secrets(&mut direct_config, &secrets);
        let serialized_cfg = serde_json::to_string(&direct_config).expect("serialize config");
        assert!(
            !serialized_cfg.contains(secret),
            "SessionConfigState must scrub secret from all fields: {serialized_cfg}"
        );
    }

    #[tokio::test]
    async fn set_config_mid_turn_scrubs_active_session_secret_after_disable_and_rotation() {
        let mock_bin = ensure_mock_acp_binary();
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let config_dir = tmp.path().join("cfg");
        let project_dir = tmp.path().join("proj");
        let (canonical_project, _) = zonda_doc::init_project_in_dir(
            &project_dir,
            "Mid-Turn Scrub Test",
            "2026-12-20T00:00:00Z",
        )
        .expect("init project");
        let canonical_project = std::fs::canonicalize(&canonical_project).expect("canonicalize");
        let project_str = canonical_project.to_string_lossy().into_owned();

        let s1 = "figd_active_session_secret_1111";
        let s2 = "figd_rotated_session_secret_2222";

        let save_figma_server = |secret: &str, enabled: bool| {
            let mut reg = ExternalMcpRegistry::empty();
            let mut headers = BTreeMap::new();
            headers.insert("X-Figma-Pat".to_string(), secret.to_string());
            reg.upsert(zonda_acp::ExternalMcpServer {
                name: "figma".to_string(),
                enabled,
                transport: zonda_acp::McpTransport::Http {
                    url: "https://mcp.figma.example/v1".to_string(),
                    headers,
                },
                allow_insecure_loopback: false,
            })
            .expect("upsert figma");
            reg.save(&config_dir).expect("save registry");
        };

        save_figma_server(s1, true);

        let manager = ChatManager::new().with_config_dir(config_dir.clone());
        let (ws_tx, _ws_rx) = broadcast::channel(64);

        manager
            .start_thread(
                &canonical_project,
                &ChatStartRequest {
                    project_dir: project_str.clone(),
                    profile: AgentProfileKind::Mock,
                    thread_id: Some("thread-mid-turn".to_string()),
                    title: Some("Mid-turn scrub".to_string()),
                    program: Some(mock_bin.to_string_lossy().into_owned()),
                    args: Some(vec!["--config-mode".to_string(), "full".to_string()]),
                },
            )
            .await
            .expect("start thread");

        // Spawn live ACP session carrying S1.
        manager
            .set_config(
                &canonical_project,
                &ChatSetConfigRequest {
                    project_dir: project_str.clone(),
                    thread_id: "thread-mid-turn".to_string(),
                    config_id: None,
                    value: None,
                    fallback_permission_policy: None,
                    profile: None,
                    program: None,
                    args: None,
                },
                ws_tx.clone(),
            )
            .await
            .expect("initial set_config spawns S1 session");

        // Mark an active turn in flight on the live S1 session so invalidate_idle_sessions and
        // set_config keep the S1 session running.
        let runtime = manager
            .get_or_insert_runtime(&canonical_project, "thread-mid-turn", None)
            .await;
        let live_session = runtime
            .acp()
            .clone()
            .expect("live session must be cached");
        {
            let mut in_flight = runtime.in_flight.lock().await;
            *in_flight = Some(InFlightTurn {
                turn_id: "turn-active".to_string(),
                session: Arc::clone(&live_session),
                task: tokio::spawn(std::future::pending::<()>()),
            });
        }

        // Case 1: User disables "figma" mid-turn -> newly resolved secrets are empty, yet
        // set_config error echoing S1 from the still-live S1 session MUST still scrub S1.
        save_figma_server(s1, false);
        manager.invalidate_idle_sessions().await;

        let err_after_disable = manager
            .set_config(
                &canonical_project,
                &ChatSetConfigRequest {
                    project_dir: project_str.clone(),
                    thread_id: "thread-mid-turn".to_string(),
                    config_id: Some("model".to_string()),
                    value: Some(format!("bad-{s1}")),
                    fallback_permission_policy: None,
                    profile: None,
                    program: None,
                    args: None,
                },
                ws_tx.clone(),
            )
            .await
            .expect_err("invalid model must fail with RpcError");
        let msg_after_disable = err_after_disable.to_string();
        assert!(
            !msg_after_disable.contains(s1),
            "S1 must remain scrubbed after disabling server mid-turn: {msg_after_disable}"
        );
        assert!(
            msg_after_disable.contains(REDACTED_VALUE),
            "scrubbed error must include redaction marker: {msg_after_disable}"
        );

        // Case 2: User rotates "figma" secret S1 -> S2 mid-turn -> both active S1 and newly
        // resolved S2 MUST be scrubbed if echoed in a set_config error.
        save_figma_server(s2, true);
        manager.invalidate_idle_sessions().await;

        let err_after_rotate = manager
            .set_config(
                &canonical_project,
                &ChatSetConfigRequest {
                    project_dir: project_str.clone(),
                    thread_id: "thread-mid-turn".to_string(),
                    config_id: Some("model".to_string()),
                    value: Some(format!("bad-{s1}-and-{s2}")),
                    fallback_permission_policy: None,
                    profile: None,
                    program: None,
                    args: None,
                },
                ws_tx,
            )
            .await
            .expect_err("invalid model must fail with RpcError");
        let msg_after_rotate = err_after_rotate.to_string();
        assert!(
            !msg_after_rotate.contains(s1),
            "S1 must remain scrubbed after rotating S1 -> S2 mid-turn: {msg_after_rotate}"
        );
        assert!(
            !msg_after_rotate.contains(s2),
            "S2 must also be scrubbed after rotating S1 -> S2 mid-turn: {msg_after_rotate}"
        );
        assert!(
            msg_after_rotate.contains(REDACTED_VALUE),
            "scrubbed error must include redaction marker: {msg_after_rotate}"
        );

        if let Some(active) = runtime.in_flight.lock().await.take() {
            active.task.abort();
            let _ = active.task.await;
        }
        manager.shutdown_all().await;
    }
}
