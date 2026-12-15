use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, broadcast};
use tokio::task::JoinHandle;
use zonda_acp::{
    AcpError, AcpSession, AgentEvent, AgentProfile, AgentProfileKind, ChatStore, ChatThread,
    ChatTurn, DEFAULT_MAX_ACP_MESSAGE_BYTES, DEFAULT_MAX_CHAT_FILE_BYTES, StopReason,
    ToolCallRecord, ToolCallStatus, TurnStatus, generate_thread_id, validate_thread_id,
};

use crate::error::DaemonError;
use crate::protocol::{
    ChatCancelResponse, ChatCloseResponse, ChatPromptRequest, ChatPromptResponse,
    ChatStartRequest, ChatThreadListResponse, ChatThreadResponse, WsServerMessage,
};
use crate::time::now_rfc3339;

const CLOSE_TASK_GRACE: Duration = Duration::from_secs(2);
const MAX_TURN_TEXT_BYTES: usize = DEFAULT_MAX_CHAT_FILE_BYTES;
const MAX_STEPS_PER_TURN: usize = 512;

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
    store_lock: Mutex<()>,
}

impl ActiveThreadRuntime {
    fn new(profile: Option<AgentProfile>) -> Self {
        Self {
            turn_start_lock: Mutex::new(()),
            profile: Mutex::new(profile),
            acp: Mutex::new(None),
            in_flight: Mutex::new(None),
            store_lock: Mutex::new(()),
        }
    }
}

/// Manages active per-thread ACP subprocess sessions, streaming WS broadcasts, cancellation,
/// and `.zonda/chats/` persistence across projects inside `zondad`.
#[derive(Default)]
pub struct ChatManager {
    threads: Mutex<BTreeMap<(PathBuf, String), Arc<ActiveThreadRuntime>>>,
}

impl ChatManager {
    pub fn new() -> Self {
        Self::default()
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
                let resolved =
                    resolve_profile(kind, req.program.as_deref(), req.args.as_ref())?;
                let changed = profile_guard.as_ref() != Some(&resolved);
                *profile_guard = Some(resolved.clone());
                (resolved, changed)
            } else if let Some(existing) = profile_guard.clone() {
                (existing, false)
            } else {
                let resolved = resolve_profile(thread.profile, None, None)?;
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

        {
            let _store_guard = runtime.store_lock.lock().await;
            thread.profile = effective_profile.kind;
            thread.updated_at = now_rfc3339();
            thread.turns.push(initial_turn.clone());
            let _ = store.save_thread(&thread)?;
        }

        // Ensure live ACP subprocess session and start the prompt; roll back the saved turn if
        // spawning or sending `session/prompt` fails so no dangling Running turn persists.
        let start_result: Result<(Arc<AcpSession>, zonda_acp::PromptTurnHandle), DaemonError> =
            async {
                let session = ensure_live_session(
                    &runtime,
                    &effective_profile,
                    canonical_project,
                    force_respawn,
                )
                .await?;

                match session.start_prompt(&req.prompt).await {
                    Ok(handle) => Ok((session, handle)),
                    Err(AcpError::SessionClosed) => {
                        let fresh = ensure_live_session(
                            &runtime,
                            &effective_profile,
                            canonical_project,
                            true,
                        )
                        .await?;
                        let handle = fresh.start_prompt(&req.prompt).await?;
                        Ok((fresh, handle))
                    }
                    Err(err) => Err(DaemonError::Acp(err)),
                }
            }
            .await;

        let (session, turn_handle) = match start_result {
            Ok(pair) => pair,
            Err(err) => {
                let _store_guard = runtime.store_lock.lock().await;
                let _ = store.save_thread(&previous_thread);
                return Err(err);
            }
        };

        let runtime_bg = Arc::clone(&runtime);
        let session_bg = Arc::clone(&session);
        let project_dir_bg = project_str.clone();
        let thread_id_bg = req.thread_id.clone();
        let turn_id_bg = turn_id.clone();

        // Hold `in_flight` across `tokio::spawn` (non-blocking) so a fast-completing turn task
        // cannot clear `in_flight` before this slot is populated.
        {
            let mut in_flight = runtime.in_flight.lock().await;
            let task = tokio::spawn(async move {
                drive_turn_stream(
                    runtime_bg,
                    session_bg,
                    store,
                    project_dir_bg,
                    thread_id_bg,
                    turn_id_bg,
                    initial_turn,
                    turn_handle,
                    ws_tx,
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

    /// Cancels and reaps every live ACP subprocess when `zondad` shuts down cleanly.
    pub async fn shutdown_all(&self) {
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
) -> Result<AgentProfile, DaemonError> {
    let profile = match program {
        Some(prog) => {
            AgentProfile::custom(kind, PathBuf::from(prog), args.cloned().unwrap_or_default())
        }
        None => {
            let mut base = AgentProfile::for_kind(kind)?;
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

    let spawned = Arc::new(AcpSession::spawn(profile, canonical_project, Vec::new()).await?);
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
    project_dir: String,
    thread_id: String,
    turn_id: String,
    mut turn: ChatTurn,
    mut handle: zonda_acp::PromptTurnHandle,
    ws_tx: broadcast::Sender<WsServerMessage>,
) {
    let mut sequence: u64 = 0;
    let mut terminal_event: Option<AgentEvent> = None;
    let mut drop_session = false;

    while let Some(item) = handle.next_event().await {
        match item {
            Ok(event) => match &event {
                AgentEvent::MessageChunk { text } => {
                    let thought_len = turn.thought_text.as_ref().map_or(0, String::len);
                    let next_total = turn
                        .assistant_text
                        .len()
                        .saturating_add(thought_len)
                        .saturating_add(text.len());
                    if next_total > MAX_TURN_TEXT_BYTES {
                        let err_msg = format!(
                            "ACP turn output exceeded maximum allowed size ({MAX_TURN_TEXT_BYTES} bytes)"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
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
                    let thought_len = turn.thought_text.as_ref().map_or(0, String::len);
                    let next_total = turn
                        .assistant_text
                        .len()
                        .saturating_add(thought_len)
                        .saturating_add(text.len());
                    if next_total > MAX_TURN_TEXT_BYTES {
                        let err_msg = format!(
                            "ACP turn output exceeded maximum allowed size ({MAX_TURN_TEXT_BYTES} bytes)"
                        );
                        turn.status = TurnStatus::Failed;
                        turn.stop_reason = Some(StopReason::Error);
                        turn.error = Some(err_msg.clone());
                        turn.completed_at = Some(now_rfc3339());
                        terminal_event = Some(AgentEvent::TurnFailed { error: err_msg });
                        drop_session = true;
                        break;
                    }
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
                    turn.steps.push(ToolCallRecord {
                        tool_call_id: step.tool_call_id.clone(),
                        title: step.title.clone(),
                        kind: step.kind.clone(),
                        status: step.status,
                        raw_input: step.raw_input.clone(),
                        raw_output: None,
                    });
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
                        if let Some(title) = &upd.title {
                            existing.title = title.clone();
                        }
                        if let Some(status) = upd.status {
                            existing.status = status;
                        }
                        if let Some(raw_output) = &upd.raw_output {
                            existing.raw_output = Some(raw_output.clone());
                        }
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
                        turn.steps.push(ToolCallRecord {
                            tool_call_id: upd.tool_call_id.clone(),
                            title: upd
                                .title
                                .clone()
                                .unwrap_or_else(|| "Tool call".to_string()),
                            kind: None,
                            status: upd.status.unwrap_or(ToolCallStatus::InProgress),
                            raw_input: None,
                            raw_output: upd.raw_output.clone(),
                        });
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
    {
        let _store_guard = runtime.store_lock.lock().await;
        if let Ok(mut persisted) = store.load_thread(&thread_id) {
            if let Some(slot) = persisted
                .turns
                .iter_mut()
                .find(|t| t.turn_id == turn.turn_id)
            {
                *slot = turn;
            } else {
                persisted.turns.push(turn);
            }
            persisted.updated_at = now_rfc3339();
            let _ = store.save_thread(&persisted);
        }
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
