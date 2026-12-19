use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zonda_acp::{
    AGENT_INSTALL_TIMEOUT, AcpError, AcpSession, AgentEvent, AgentInstallError, AgentProfile,
    AgentProfileKind, ChatStore, ChatThread, ChatTurn, DEFAULT_MAX_ACP_MESSAGE_BYTES,
    DEFAULT_MAX_CHAT_FILE_BYTES, PermissionDecision, RenderedSessionContext, StopReason,
    ToolCallRecord, ToolCallStatus, TurnItem, TurnSnapshotContext, TurnStatus,
    build_zonda_mcp_server_config,
    generate_thread_id, install_managed_agent, managed_agent_package, validate_thread_id,
};

use crate::error::DaemonError;
use crate::mcp::MCP_ENDPOINT_PATH;
use crate::protocol::{
    ChatAgentInstallRequest, ChatAgentState, ChatAgentStatusRequest, ChatAgentStatusResponse,
    ChatCancelResponse, ChatCloseResponse, ChatPermissionAnswerRequest,
    ChatPermissionAnswerResponse, ChatPromptRequest, ChatPromptResponse, ChatStartRequest,
    ChatThreadListResponse, ChatThreadResponse, WsServerMessage,
};
use crate::security::SecurityState;
use crate::time::now_rfc3339;

const CLOSE_TASK_GRACE: Duration = Duration::from_secs(2);
const MAX_STEPS_PER_TURN: usize = 512;

/// Async callback invoked by [`ChatManager`] upon completion of a mutating AI turn to capture
/// the automatic post-turn `.zonda/history.db` Time Travel Snapshot.
pub(crate) type PostTurnSnapshotCallback = Arc<
    dyn Fn(PathBuf, String, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync,
>;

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
    acp: Mutex<Option<Arc<AcpSession>>>,
    in_flight: Mutex<Option<InFlightTurn>>,
    turn_mutation: Mutex<Option<TurnMutationState>>,
    store_lock: Mutex<()>,
}

impl ActiveThreadRuntime {
    fn new(profile: Option<AgentProfile>) -> Self {
        Self {
            turn_start_lock: Mutex::new(()),
            profile: Mutex::new(profile),
            acp: Mutex::new(None),
            in_flight: Mutex::new(None),
            turn_mutation: Mutex::new(None),
            store_lock: Mutex::new(()),
        }
    }
}

/// Manages active per-thread ACP subprocess sessions, streaming WS broadcasts, cancellation,
/// per-session MCP bearer tokens, per-turn snapshot tracking, and `.zonda/chats/` persistence
/// across projects inside `zondad`.
#[derive(Default)]
pub struct ChatManager {
    threads: Mutex<BTreeMap<(PathBuf, String), Arc<ActiveThreadRuntime>>>,
    mcp_security: Option<SecurityState>,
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
                let _ = session.close().await;
                ChatAgentStatusResponse {
                    agent_name: init.agent_name,
                    agent_version: init.agent_version,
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
        })
    }

    pub async fn list_threads(
        &self,
        canonical_project: &Path,
    ) -> Result<ChatThreadListResponse, DaemonError> {
        let store = ChatStore::new(canonical_project)?;
        let threads = store.list_threads()?;
        Ok(ChatThreadListResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            threads,
        })
    }

    pub async fn get_thread(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Result<ChatThreadResponse, DaemonError> {
        validate_thread_id(thread_id)?;
        let store = ChatStore::new(canonical_project)?;
        let thread = store.load_thread(thread_id)?;
        Ok(ChatThreadResponse {
            project_dir: canonical_project.to_string_lossy().into_owned(),
            thread,
        })
    }

    pub async fn send_prompt(
        &self,
        canonical_project: &Path,
        req: &ChatPromptRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        self.send_prompt_with_snapshot_hook(canonical_project, req, ws_tx, None)
            .await
    }

    pub(crate) async fn send_prompt_with_snapshot_hook(
        &self,
        canonical_project: &Path,
        req: &ChatPromptRequest,
        ws_tx: broadcast::Sender<WsServerMessage>,
        post_turn_snapshot: Option<PostTurnSnapshotCallback>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        self.send_prompt_with_context_and_snapshot_hook(
            canonical_project,
            req,
            ws_tx,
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
        session_context: Option<RenderedSessionContext>,
        post_turn_snapshot: Option<PostTurnSnapshotCallback>,
    ) -> Result<ChatPromptResponse, DaemonError> {
        validate_thread_id(&req.thread_id)?;
        if req.prompt.trim().is_empty() {
            return Err(DaemonError::InvalidChatPrompt {
                reason: "prompt cannot be empty or whitespace",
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

        // Load persisted thread under per-thread store lock so restarts reload cleanly.
        let mut thread = {
            let _store_guard = runtime.store_lock.lock().await;
            store.load_thread(&req.thread_id)?
        };

        // Resolve effective ACP profile and determine whether a fresh subprocess is needed.
        let (effective_profile, force_respawn) = {
            let mut profile_guard = runtime.profile.lock().await;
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
                *profile_guard = Some(resolved.clone());
                (resolved, changed)
            } else if let Some(existing) = profile_guard.clone() {
                (existing, false)
            } else {
                let resolved =
                    resolve_profile(thread.profile, None, None, self.agents_dir.as_deref())?;
                *profile_guard = Some(resolved.clone());
                (resolved, false)
            }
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
            status: TurnStatus::Running,
            stop_reason: None,
            error: None,
            started_at,
            completed_at: None,
        };

        let saved_bytes = {
            let _store_guard = runtime.store_lock.lock().await;
            thread.profile = effective_profile.kind;
            thread.updated_at = now_rfc3339();
            thread.turns.push(initial_turn.clone());
            let _ = store.save_thread(&thread)?;
            serde_json::to_string_pretty(&thread)
                .map(|s| s.len().saturating_add(1))
                .unwrap_or(DEFAULT_MAX_CHAT_FILE_BYTES)
        };
        let turn_byte_budget = DEFAULT_MAX_CHAT_FILE_BYTES.saturating_sub(saved_bytes);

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

        // Ensure live ACP subprocess session and start the prompt; roll back the saved turn if
        // spawning or sending `session/prompt` fails so no dangling Running turn persists.
        let start_result: Result<(Arc<AcpSession>, zonda_acp::PromptTurnHandle), DaemonError> =
            async {
                let session = ensure_live_session(
                    &runtime,
                    &effective_profile,
                    canonical_project,
                    &req.thread_id,
                    self.mcp_security.as_ref(),
                    session_context.as_ref(),
                    force_respawn,
                )
                .await?;

                match session
                    .start_prompt_with_context(&req.prompt, session_context.as_ref())
                    .await
                {
                    Ok(handle) => Ok((session, handle)),
                    Err(AcpError::SessionClosed) => {
                        let fresh = ensure_live_session(
                            &runtime,
                            &effective_profile,
                            canonical_project,
                            &req.thread_id,
                            self.mcp_security.as_ref(),
                            session_context.as_ref(),
                            true,
                        )
                        .await?;
                        let handle = fresh
                            .start_prompt_with_context(&req.prompt, session_context.as_ref())
                            .await?;
                        Ok((fresh, handle))
                    }
                    Err(err) => Err(DaemonError::Acp(err)),
                }
            }
            .await;

        let (session, turn_handle) = match start_result {
            Ok(pair) => pair,
            Err(err) => {
                {
                    let mut mut_guard = runtime.turn_mutation.lock().await;
                    if mut_guard.as_ref().is_some_and(|m| m.turn_id == turn_id) {
                        *mut_guard = None;
                    }
                }
                let _store_guard = runtime.store_lock.lock().await;
                let _ = store.save_thread(&previous_thread);
                return Err(err);
            }
        };

        let runtime_bg = Arc::clone(&runtime);
        let session_bg = Arc::clone(&session);
        let project_path_bg = canonical_project.to_path_buf();
        let project_dir_bg = project_str.clone();
        let thread_id_bg = req.thread_id.clone();
        let turn_id_bg = turn_id.clone();
        let mcp_security_bg = self.mcp_security.clone();

        // Hold `in_flight` across `tokio::spawn` (non-blocking) so a fast-completing turn task
        // cannot clear `in_flight` before this slot is populated.
        {
            let mut in_flight = runtime.in_flight.lock().await;
            let task = tokio::spawn(async move {
                drive_turn_stream(
                    runtime_bg,
                    session_bg,
                    store,
                    project_path_bg,
                    project_dir_bg,
                    thread_id_bg,
                    turn_id_bg,
                    initial_turn,
                    turn_byte_budget,
                    turn_handle,
                    ws_tx,
                    mcp_security_bg,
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
                session.cancel().await?;
                return Ok(ChatCancelResponse {
                    project_dir: project_str,
                    thread_id: thread_id.to_string(),
                    cancelled: true,
                });
            }
        }

        // Verify thread exists on disk so missing threads return 404 consistently.
        let store = ChatStore::new(canonical_project)?;
        let _ = store.load_thread(thread_id)?;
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
                    Err(err) => return Err(DaemonError::Acp(err)),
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

    pub async fn close_thread(
        &self,
        canonical_project: &Path,
        thread_id: &str,
    ) -> Result<ChatCloseResponse, DaemonError> {
        validate_thread_id(thread_id)?;
        let key = (canonical_project.to_path_buf(), thread_id.to_string());
        let runtime_opt = {
            let mut map = self.threads.lock().await;
            map.remove(&key)
        };

        let project_str = canonical_project.to_string_lossy().into_owned();
        if let Some(runtime) = runtime_opt {
            if let Some(sec) = &self.mcp_security {
                sec.revoke_mcp_session_tokens(canonical_project, thread_id);
            }
            teardown_runtime(&runtime).await;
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

    /// Cancels and reaps every live ACP subprocess and revokes all session MCP tokens when
    /// `zondad` shuts down cleanly.
    pub async fn shutdown_all(&self) {
        if let Some(sec) = &self.mcp_security {
            sec.revoke_all_mcp_session_tokens();
        }
        let runtimes: Vec<Arc<ActiveThreadRuntime>> = {
            let mut map = self.threads.lock().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        for runtime in runtimes {
            teardown_runtime(&runtime).await;
        }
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

async fn ensure_live_session(
    runtime: &ActiveThreadRuntime,
    profile: &AgentProfile,
    canonical_project: &Path,
    thread_id: &str,
    mcp_security: Option<&SecurityState>,
    initial_context: Option<&RenderedSessionContext>,
    force_respawn: bool,
) -> Result<Arc<AcpSession>, DaemonError> {
    let old_session = {
        let mut guard = runtime.acp.lock().await;
        if !force_respawn && let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        guard.take()
    };

    if let Some(old) = old_session {
        let _ = old.shutdown().await;
    }

    let mcp_servers = match mcp_security {
        Some(sec) => {
            let session_token =
                sec.issue_mcp_session_token(canonical_project.to_path_buf(), thread_id.to_string())?;
            let url = format!(
                "http://127.0.0.1:{}{}",
                sec.expected_port(),
                MCP_ENDPOINT_PATH
            );
            let cfg = build_zonda_mcp_server_config(&url, &session_token)?;
            vec![cfg]
        }
        None => Vec::new(),
    };

    let spawned =
        match AcpSession::spawn_with_context(profile, canonical_project, mcp_servers, initial_context)
            .await
        {
        Ok(session) => Arc::new(session),
        Err(err) => {
            if let Some(sec) = mcp_security {
                sec.revoke_mcp_session_tokens(canonical_project, thread_id);
            }
            return Err(DaemonError::Acp(err));
        }
    };
    if !spawned.initialize_result().supports_mcp_http
        && let Some(sec) = mcp_security
    {
        sec.revoke_mcp_session_tokens(canonical_project, thread_id);
    }
    let mut guard = runtime.acp.lock().await;
    *guard = Some(Arc::clone(&spawned));
    Ok(spawned)
}

async fn teardown_runtime(runtime: &ActiveThreadRuntime) {
    let in_flight = {
        let mut guard = runtime.in_flight.lock().await;
        guard.take()
    };
    if let Some(active) = in_flight {
        let _ = active.session.cancel().await;
        let _ = active.session.shutdown().await;
        let mut task = active.task;
        if tokio::time::timeout(CLOSE_TASK_GRACE, &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }

    {
        let mut mut_guard = runtime.turn_mutation.lock().await;
        *mut_guard = None;
    }

    let cached_session = {
        let mut guard = runtime.acp.lock().await;
        guard.take()
    };
    if let Some(session) = cached_session {
        let _ = session.shutdown().await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn drive_turn_stream(
    runtime: Arc<ActiveThreadRuntime>,
    session: Arc<AcpSession>,
    store: ChatStore,
    canonical_project: PathBuf,
    project_dir: String,
    thread_id: String,
    turn_id: String,
    mut turn: ChatTurn,
    turn_byte_budget: usize,
    mut handle: zonda_acp::PromptTurnHandle,
    ws_tx: broadcast::Sender<WsServerMessage>,
    mcp_security: Option<SecurityState>,
    post_turn_snapshot: Option<PostTurnSnapshotCallback>,
) {
    let mut sequence: u64 = 0;
    let mut accumulated_bytes: usize = 0;
    let mut terminal_event: Option<AgentEvent> = None;
    let mut drop_session = false;

    while let Some(item) = handle.next_item().await {
        let item = match item {
            Ok(TurnItem::Permission(mut request)) => {
                // Agents may leave the title out of the question; the step they announced for
                // the same tool call carries it.
                if request.title.is_none() {
                    request.title = turn
                        .steps
                        .iter()
                        .find(|step| step.tool_call_id == request.tool_call_id)
                        .map(|step| step.title.clone());
                }
                let _ = ws_tx.send(WsServerMessage::PermissionRequest {
                    project_dir: project_dir.clone(),
                    thread_id: thread_id.clone(),
                    turn_id: turn_id.clone(),
                    request,
                });
                continue;
            }
            Ok(TurnItem::Event(event)) => Ok(event),
            Err(err) => Err(err),
        };
        match item {
            Ok(event) => match &event {
                AgentEvent::MessageChunk { text } => {
                    let delta = json_value_byte_cost(text);
                    let next_total = accumulated_bytes.saturating_add(delta);
                    if next_total > turn_byte_budget {
                        let err_msg = format!(
                            "ACP turn output exceeded remaining chat file budget ({turn_byte_budget} bytes)"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
                    accumulated_bytes = next_total;
                    turn.assistant_text.push_str(text);
                    sequence = sequence.saturating_add(1);
                    let _ = ws_tx.send(WsServerMessage::AgentEvent {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        sequence,
                        event,
                    });
                }
                AgentEvent::ThoughtChunk { text } => {
                    let delta = json_value_byte_cost(text);
                    let next_total = accumulated_bytes.saturating_add(delta);
                    if next_total > turn_byte_budget {
                        let err_msg = format!(
                            "ACP turn output exceeded remaining chat file budget ({turn_byte_budget} bytes)"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
                    accumulated_bytes = next_total;
                    turn.thought_text
                        .get_or_insert_with(String::new)
                        .push_str(text);
                    sequence = sequence.saturating_add(1);
                    let _ = ws_tx.send(WsServerMessage::AgentEvent {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        sequence,
                        event,
                    });
                }
                AgentEvent::ToolCall(step) => {
                    if turn.steps.len() >= MAX_STEPS_PER_TURN {
                        let err_msg = format!(
                            "ACP turn exceeded maximum allowed tool-call steps ({MAX_STEPS_PER_TURN})"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
                    let record = ToolCallRecord {
                        tool_call_id: step.tool_call_id.clone(),
                        title: step.title.clone(),
                        kind: step.kind.clone(),
                        status: step.status,
                        raw_input: step.raw_input.clone(),
                        raw_output: None,
                    };
                    let delta = json_pretty_byte_cost(&record);
                    let next_total = accumulated_bytes.saturating_add(delta);
                    if next_total > turn_byte_budget {
                        let err_msg = format!(
                            "ACP turn step payload exceeded remaining chat file budget ({turn_byte_budget} bytes)"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
                    accumulated_bytes = next_total;
                    turn.steps.push(record);
                    sequence = sequence.saturating_add(1);
                    let _ = ws_tx.send(WsServerMessage::AgentEvent {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        sequence,
                        event,
                    });
                }
                AgentEvent::ToolCallUpdate(upd) => {
                    if let Some(existing) = turn
                        .steps
                        .iter_mut()
                        .find(|s| s.tool_call_id == upd.tool_call_id)
                    {
                        let old_cost = json_pretty_byte_cost(existing);
                        let mut updated = existing.clone();
                        if let Some(title) = &upd.title {
                            updated.title = title.clone();
                        }
                        if let Some(status) = upd.status {
                            updated.status = status;
                        }
                        if let Some(raw_output) = &upd.raw_output {
                            updated.raw_output = Some(raw_output.clone());
                        }
                        let new_cost = json_pretty_byte_cost(&updated);
                        let delta = new_cost.saturating_sub(old_cost);
                        let next_total = accumulated_bytes.saturating_add(delta);
                        if next_total > turn_byte_budget {
                            let err_msg = format!(
                                "ACP turn step update exceeded remaining chat file budget ({turn_byte_budget} bytes)"
                            );
                            turn.status = TurnStatus::Failed;
                            turn.stop_reason = Some(StopReason::Error);
                            turn.error = Some(err_msg.clone());
                            turn.completed_at = Some(now_rfc3339());
                            terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                            drop_session = true;
                            break;
                        }
                        accumulated_bytes = next_total;
                        *existing = updated;
                    } else {
                        if turn.steps.len() >= MAX_STEPS_PER_TURN {
                            let err_msg = format!(
                                "ACP turn exceeded maximum allowed tool-call steps ({MAX_STEPS_PER_TURN})"
                            );
                            turn.status = TurnStatus::Failed;
                            turn.stop_reason = Some(StopReason::Error);
                            turn.error = Some(err_msg.clone());
                            turn.completed_at = Some(now_rfc3339());
                            terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                            drop_session = true;
                            break;
                        }
                        let record = ToolCallRecord {
                            tool_call_id: upd.tool_call_id.clone(),
                            title: upd
                                .title
                                .clone()
                                .unwrap_or_else(|| "Tool call".to_string()),
                            kind: None,
                            status: upd.status.unwrap_or(ToolCallStatus::InProgress),
                            raw_input: None,
                            raw_output: upd.raw_output.clone(),
                        };
                        let delta = json_pretty_byte_cost(&record);
                        let next_total = accumulated_bytes.saturating_add(delta);
                        if next_total > turn_byte_budget {
                            let err_msg = format!(
                                "ACP turn step update exceeded remaining chat file budget ({turn_byte_budget} bytes)"
                            );
                            turn.status = TurnStatus::Failed;
                            turn.stop_reason = Some(StopReason::Error);
                            turn.error = Some(err_msg.clone());
                            turn.completed_at = Some(now_rfc3339());
                            terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                            drop_session = true;
                            break;
                        }
                        accumulated_bytes = next_total;
                        turn.steps.push(record);
                    }
                    sequence = sequence.saturating_add(1);
                    let _ = ws_tx.send(WsServerMessage::AgentEvent {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        sequence,
                        event,
                    });
                }
                AgentEvent::TurnCompleted { stop_reason } => {
                    turn.status = match stop_reason {
                        StopReason::Cancelled => TurnStatus::Cancelled,
                        StopReason::Error => TurnStatus::Failed,
                        StopReason::EndTurn | StopReason::MaxTokens | StopReason::Refusal => {
                            TurnStatus::Completed
                        }
                    };
                    turn.stop_reason = Some(*stop_reason);
                    turn.completed_at = Some(now_rfc3339());
                    terminal_event = Some(event);
                    break;
                }
                AgentEvent::TurnFailed { error } => {
                    turn.status = TurnStatus::Failed;
                    turn.stop_reason = Some(StopReason::Error);
                    turn.error = Some(error.clone());
                    turn.completed_at = Some(now_rfc3339());
                    terminal_event = Some(event);
                    drop_session = true;
                    break;
                }
            },
            Err(err) => {
                let err_msg = err.to_string();
                turn.status = TurnStatus::Failed;
                turn.stop_reason = Some(StopReason::Error);
                turn.error = Some(err_msg.clone());
                turn.completed_at = Some(now_rfc3339());
                terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                drop_session = true;
                break;
            }
        }
    }

    if terminal_event.is_none() {
        let err_msg = "ACP session closed before turn completion".to_string();
        turn.status = TurnStatus::Failed;
        turn.stop_reason = Some(StopReason::Error);
        turn.error = Some(err_msg.clone());
        turn.completed_at = Some(now_rfc3339());
        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
        drop_session = true;
    }

    // Persist the completed/cancelled/failed turn atomically BEFORE broadcasting the terminal
    // WebSocket event so subscribers observe durable `.zonda/chats/` state immediately.
    // Never silently drop a save error: fall back to a compact truncated Failed turn so the
    // thread never remains stuck with a permanent `Running` turn on disk.
    let persist_error: Option<String> = {
        let _store_guard = runtime.store_lock.lock().await;
        match store.load_thread(&thread_id) {
            Ok(mut persisted) => {
                let mut turn_to_save = turn;
                upsert_turn(&mut persisted, turn_to_save.clone());
                persisted.updated_at = now_rfc3339();

                match store.save_thread(&persisted) {
                    Ok(_) => None,
                    Err(save_err) => {
                        let reason = format!("failed to persist turn output: {save_err}");
                        turn_to_save.status = TurnStatus::Failed;
                        turn_to_save.stop_reason = Some(StopReason::Error);
                        turn_to_save.error = Some(reason.clone());
                        turn_to_save.assistant_text.clear();
                        turn_to_save.thought_text = None;
                        turn_to_save.steps.clear();
                        if turn_to_save.completed_at.is_none() {
                            turn_to_save.completed_at = Some(now_rfc3339());
                        }
                        upsert_turn(&mut persisted, turn_to_save.clone());
                        persisted.updated_at = now_rfc3339();

                        if store.save_thread(&persisted).is_err() {
                            // If even the compact error message exceeded the 4 MiB boundary,
                            // shorten prompt/error cleanly so the Failed state still persists.
                            turn_to_save.error =
                                Some("turn output exceeded chat file size limit".to_string());
                            truncate_utf8_in_place(&mut turn_to_save.prompt, 128);
                            upsert_turn(&mut persisted, turn_to_save);
                            persisted.updated_at = now_rfc3339();
                            let _ = store.save_thread(&persisted);
                        }
                        Some(reason)
                    }
                }
            }
            Err(load_err) => Some(format!(
                "failed to reload chat thread for terminal save: {load_err}"
            )),
        }
    };

    if let Some(err_msg) = persist_error {
        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
        drop_session = true;
    }

    if drop_session {
        let should_shutdown = {
            let mut guard = runtime.acp.lock().await;
            if guard
                .as_ref()
                .is_some_and(|existing| Arc::ptr_eq(existing, &session))
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(broken) = should_shutdown {
            if let Some(sec) = &mcp_security {
                sec.revoke_mcp_session_tokens(&canonical_project, &thread_id);
            }
            let _ = broken.shutdown().await;
        }
    }

    // If this AI turn performed at least one mutation via Zonda MCP, capture an automatic
    // post-turn Time Travel Snapshot in `.zonda/history.db` BEFORE clearing in-flight state
    // and broadcasting the terminal WebSocket event.
    let had_mutations = {
        let mut mut_guard = runtime.turn_mutation.lock().await;
        if mut_guard.as_ref().is_some_and(|m| m.turn_id == turn_id) {
            mut_guard
                .take()
                .is_some_and(|m| m.mutation_count > 0)
        } else {
            false
        }
    };
    if had_mutations && let Some(hook) = post_turn_snapshot {
        hook(canonical_project, thread_id.clone(), turn_id.clone()).await;
    }

    // Clear in-flight state BEFORE sending terminal WS frame so immediate follow-up turns succeed.
    {
        let mut guard = runtime.in_flight.lock().await;
        if guard.as_ref().is_some_and(|t| t.turn_id == turn_id) {
            *guard = None;
        }
    }

    if let Some(final_ev) = terminal_event {
        sequence = sequence.saturating_add(1);
        let _ = ws_tx.send(WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            sequence,
            event: final_ev,
        });
    }
}

fn upsert_turn(thread: &mut ChatThread, turn: ChatTurn) {
    if let Some(slot) = thread.turns.iter_mut().find(|t| t.turn_id == turn.turn_id) {
        *slot = turn;
    } else {
        thread.turns.push(turn);
    }
}

fn json_value_byte_cost<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len())
}

fn json_pretty_byte_cost<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_string_pretty(value).map_or(0, |s| s.len().saturating_add(8))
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
