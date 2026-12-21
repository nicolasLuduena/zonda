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
    AgentProfileKind, AttachmentSourceKind, ChatAttachmentRecord, ChatStore, ChatThread,
    ChatThreadPreferences, ChatTurn, DEFAULT_MAX_ACP_MESSAGE_BYTES, DEFAULT_MAX_CHAT_FILE_BYTES,
    FallbackPermissionPolicy, MAX_ATTACHMENTS_PER_PROMPT, PermissionDecision, PermissionOptionKind,
    PermissionRequest, PromptContentBlock, RenderedSessionContext, SessionConfigCategory,
    SessionConfigState, StopReason, ToolCallRecord, ToolCallStatus, TurnDiffSummary, TurnItem,
    TurnSnapshotContext, TurnSnapshotLink, TurnStatus,
    build_zonda_mcp_server_config, encode_attachment_from_path, encode_text_attachment,
    estimate_file_attachment_wire_bytes, estimate_text_attachment_wire_bytes, generate_thread_id,
    install_managed_agent, managed_agent_package, path_to_file_uri, validate_thread_id,
};
use zonda_doc::{
    Project, load_project_dir, read_copy_docs, resolve_copy_doc_path, resolve_smart_media_path,
    validate_copy_doc_content, validate_copy_doc_path, validate_no_traversal,
};
use zonda_media::MediaError;

use crate::error::DaemonError;
use crate::mcp::MCP_ENDPOINT_PATH;
use crate::protocol::{
    ChatAgentInstallRequest, ChatAgentState, ChatAgentStatusRequest, ChatAgentStatusResponse,
    ChatAttachmentInput, ChatCancelResponse, ChatCloseResponse, ChatPermissionAnswerRequest,
    ChatPermissionAnswerResponse, ChatPromptRequest, ChatPromptResponse, ChatSetConfigRequest,
    ChatSetConfigResponse, ChatStartRequest, ChatThreadListResponse, ChatThreadResponse,
    WsServerMessage,
};
use crate::security::SecurityState;
use crate::time::now_rfc3339;

const CLOSE_TASK_GRACE: Duration = Duration::from_secs(2);
const MAX_STEPS_PER_TURN: usize = 512;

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
    /// Per-project gate serializing `send_prompt` startup arming against `POST /v1/chats/undo-turn`
    /// so an active-turn check + snapshot restore cannot race a concurrently starting prompt.
    project_turn_gates: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>,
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

        // Replays saved preferences when this call has to spawn (or respawn) the live session.
        let outcome: Result<(Arc<AcpSession>, SessionConfigState, ChatThreadPreferences), DaemonError> =
            async {
                let mut session = ensure_live_session(
                    &runtime,
                    &effective_profile,
                    canonical_project,
                    &req.thread_id,
                    self.mcp_security.as_ref(),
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

        let (session, session_config, preferences) = match outcome {
            Ok(triple) => triple,
            Err(err) => {
                rollback_respawned_session(
                    &runtime,
                    self.mcp_security.as_ref(),
                    canonical_project,
                    &req.thread_id,
                    force_respawn,
                )
                .await;
                return Err(err);
            }
        };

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

        // Load persisted thread under per-thread store lock so restarts reload cleanly.
        let mut thread = {
            let _store_guard = runtime.store_lock.lock().await;
            store.load_thread(&req.thread_id)?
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
            (resolved, changed, previous)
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
        // Commit the candidate profile only after the turn was saved within thread limits.
        {
            let mut profile_guard = runtime.profile.lock().await;
            *profile_guard = Some(effective_profile.clone());
        }
        let mut turn_byte_budget = DEFAULT_MAX_CHAT_FILE_BYTES.saturating_sub(saved_bytes);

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
                rollback_respawned_session(
                    &runtime,
                    self.mcp_security.as_ref(),
                    canonical_project,
                    &req.thread_id,
                    force_respawn,
                )
                .await;
                let _store_guard = runtime.store_lock.lock().await;
                let _ = store.save_thread(&previous_thread);
                let mut profile_guard = runtime.profile.lock().await;
                *profile_guard = previous_profile;
                return Err(err);
            }
        };
        let mut initial_turn = initial_turn;
        turn_byte_budget =
            turn_byte_budget.saturating_sub(json_pretty_byte_cost(&attachment_records));
        initial_turn.attachments = attachment_records;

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
            if runtime.acp.lock().await.is_some() {
                return true;
            }
        }
        false
    }

    /// Removes idle cached thread runtime entries for `canonical_project` (only those with no
    /// active/starting turn and no live ACP subprocess).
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
            let has_acp = runtime.acp.lock().await.is_some();
            if !has_active_turn && !has_acp {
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
            let mut map = self.threads.lock().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        for runtime in runtimes {
            teardown_runtime(&runtime).await;
        }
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

async fn rollback_respawned_session(
    runtime: &ActiveThreadRuntime,
    mcp_security: Option<&SecurityState>,
    canonical_project: &Path,
    thread_id: &str,
    force_respawn: bool,
) {
    if force_respawn {
        if let Some(stale) = runtime.acp.lock().await.take() {
            let _ = stale.shutdown().await;
        }
        if let Some(sec) = mcp_security {
            sec.revoke_mcp_session_tokens(canonical_project, thread_id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn ensure_live_session(
    runtime: &ActiveThreadRuntime,
    profile: &AgentProfile,
    canonical_project: &Path,
    thread_id: &str,
    mcp_security: Option<&SecurityState>,
    initial_context: Option<&RenderedSessionContext>,
    preferences: &ChatThreadPreferences,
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
    replay_saved_preferences(&spawned, preferences).await;
    if !spawned.initialize_result().supports_mcp_http
        && let Some(sec) = mcp_security
    {
        sec.revoke_mcp_session_tokens(canonical_project, thread_id);
    }
    let mut guard = runtime.acp.lock().await;
    *guard = Some(Arc::clone(&spawned));
    Ok(spawned)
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
                match try_cautious_auto_approve(
                    runtime.as_ref(),
                    &store,
                    session.as_ref(),
                    &thread_id,
                    &request,
                )
                .await
                {
                    AutoApproveOutcome::Approved => continue,
                    AutoApproveOutcome::Failed(err) => {
                        let err_msg = err.to_string();
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
                    AutoApproveOutcome::Ask => {}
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
                AgentEvent::ConfigOptionsUpdated { .. } | AgentEvent::CurrentModeUpdated { .. } => {
                    let session_config = session.session_config().await;
                    let preferences = sync_preferences_from_session_config(
                        &runtime,
                        &store,
                        &thread_id,
                        &session_config,
                    )
                    .await;
                    let prompt_capabilities =
                        session.initialize_result().prompt_capabilities;
                    sequence = sequence.saturating_add(1);
                    let _ = ws_tx.send(WsServerMessage::AgentEvent {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                        sequence,
                        event: event.clone(),
                    });
                    let _ = ws_tx.send(WsServerMessage::ChatSessionConfigUpdated {
                        project_dir: project_dir.clone(),
                        thread_id: thread_id.clone(),
                        session_config,
                        preferences,
                        prompt_capabilities,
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

    // If this AI turn performed at least one mutation via Zonda MCP, capture an automatic
    // post-turn Time Travel Snapshot in `.zonda/history.db` and compute its structured
    // TurnSnapshotLink + TurnDiffSummary BEFORE persisting the completed turn and broadcasting
    // the terminal WebSocket event so durable `.zonda/chats/` state includes the Turn Receipt.
    let mutation_info = {
        let mut mut_guard = runtime.turn_mutation.lock().await;
        if mut_guard.as_ref().is_some_and(|m| m.turn_id == turn_id) {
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
        && let Some((link, summary)) =
            hook(canonical_project.clone(), thread_id.clone(), turn_id.clone(), pre_snap_id).await
    {
        turn.snapshot_link = Some(link.clone());
        turn.diff_summary = Some(summary.clone());
        turn_receipt = Some((link, summary));
    }

    // Persist the completed/cancelled/failed turn atomically BEFORE broadcasting the terminal
    // WebSocket event so subscribers observe durable `.zonda/chats/` state immediately.
    // Never silently drop a save error: fall back to a compact truncated Failed turn so the
    // thread never remains stuck with a permanent `Running` turn on disk.
    let persist_error: Option<String> = {
        let _store_guard = runtime.store_lock.lock().await;
        persist_terminal_turn(&store, &thread_id, turn)
    };

    if let Some(err_msg) = persist_error {
        turn_receipt = None;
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

    // Clear in-flight state BEFORE sending terminal WS frame so immediate follow-up turns succeed.
    {
        let mut guard = runtime.in_flight.lock().await;
        if guard.as_ref().is_some_and(|t| t.turn_id == turn_id) {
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

fn persist_terminal_turn(store: &ChatStore, thread_id: &str, turn: ChatTurn) -> Option<String> {
    match store.load_thread(thread_id) {
        Ok(mut persisted) => {
            let mut turn_to_save = turn;
            upsert_turn(&mut persisted, turn_to_save.clone());
            persisted.updated_at = now_rfc3339();

            match store.save_thread(&persisted) {
                Ok(_) => None,
                Err(save_err @ AcpError::FileTooLarge { .. }) => {
                    let reason = format!("failed to persist turn output: {save_err}");
                    turn_to_save.status = TurnStatus::Failed;
                    turn_to_save.stop_reason = Some(StopReason::Error);
                    turn_to_save.error = Some(reason.clone());
                    turn_to_save.assistant_text.clear();
                    turn_to_save.thought_text = None;
                    turn_to_save.steps.clear();
                    // Never leave a stale Turn Receipt on a failed turn whose receipt broadcast
                    // is suppressed.
                    turn_to_save.snapshot_link = None;
                    turn_to_save.diff_summary = None;
                    if turn_to_save.completed_at.is_none() {
                        turn_to_save.completed_at = Some(now_rfc3339());
                    }
                    upsert_turn(&mut persisted, turn_to_save.clone());
                    persisted.updated_at = now_rfc3339();

                    match store.save_thread(&persisted) {
                        Ok(_) => Some(reason),
                        Err(AcpError::FileTooLarge { .. }) => {
                            // If even the compact error message exceeded the 4 MiB boundary,
                            // strip optional fields and shorten prompt/error cleanly so the
                            // Failed state still persists without retaining a stale receipt.
                            turn_to_save.attachments.clear();
                            turn_to_save.error =
                                Some("turn output exceeded chat file size limit".to_string());
                            truncate_utf8_in_place(&mut turn_to_save.prompt, 128);
                            upsert_turn(&mut persisted, turn_to_save.clone());
                            persisted.updated_at = now_rfc3339();

                            match store.save_thread(&persisted) {
                                Ok(_) => Some(reason),
                                Err(AcpError::FileTooLarge { .. }) => {
                                    // Near the hard file-size ceiling (e.g. a Running turn saved
                                    // within a few bytes of the cap), adding error/stop_reason/
                                    // completed_at fields can still overflow. Shrink to a minimal
                                    // Failed turn (strictly smaller than Running because `"failed"`
                                    // is shorter than `"running"` and prompt + all optional fields
                                    // are cleared), preserving every prior historical turn intact.
                                    turn_to_save.prompt.clear();
                                    turn_to_save.error = None;
                                    turn_to_save.stop_reason = None;
                                    turn_to_save.completed_at = None;
                                    upsert_turn(&mut persisted, turn_to_save);
                                    persisted.updated_at = now_rfc3339();

                                    if let Err(retry_err) = store.save_thread(&persisted) {
                                        eprintln!(
                                            "zondad error: failed to persist fallback failed turn for thread `{thread_id}`: {retry_err}"
                                        );
                                        return Some(format!(
                                            "{reason} (fallback persistence failed: {retry_err})"
                                        ));
                                    }
                                    Some(reason)
                                }
                                Err(retry_err) => {
                                    eprintln!(
                                        "zondad error: failed to persist fallback failed turn for thread `{thread_id}`: {retry_err}"
                                    );
                                    Some(format!(
                                        "{reason} (fallback persistence failed: {retry_err})"
                                    ))
                                }
                            }
                        }
                        Err(retry_err) => {
                            eprintln!(
                                "zondad error: failed to persist fallback failed turn for thread `{thread_id}`: {retry_err}"
                            );
                            Some(format!(
                                "{reason} (fallback persistence failed: {retry_err})"
                            ))
                        }
                    }
                }
                Err(save_err) => {
                    // Never compact or prune historical turns on non-size errors (e.g. ENOSPC,
                    // EACCES, read-only filesystem, or validation errors).
                    eprintln!(
                        "zondad error: failed to persist terminal turn for thread `{thread_id}`: {save_err}"
                    );
                    Some(format!("failed to persist turn output: {save_err}"))
                }
            }
        }
        Err(load_err) => Some(format!(
            "failed to reload chat thread for terminal save: {load_err}"
        )),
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

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_acp::{ChatParseLimits, EntityDiffIds};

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

        let persist_err = persist_terminal_turn(&store, "thread-fallback", oversized_turn);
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

        let persist_err = persist_terminal_turn(&store, "thread-tight-ceiling", completed_turn);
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

        let persist_err = persist_terminal_turn(&store, "thread-4mib-edge", oversized_turn);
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

        let persist_err = persist_terminal_turn(&store, "thread-rofs", completed_turn);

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
}
