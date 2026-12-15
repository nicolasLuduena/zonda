use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bounds::{AcpLimits, validate_json_depth, validate_no_traversal};
use crate::context::{RenderedSessionContext, SESSION_CONTEXT_PROMPT_ROLE};
use crate::error::AcpError;
use crate::host::validate_mcp_server_config;
use crate::profile::{AgentProfile, AgentProfileKind, McpServerConfig, McpTransport};
use crate::protocol::{
    ACP_PROTOCOL_VERSION, AgentEvent, InitializeResult, StopReason, parse_session_update,
    parse_stop_reason,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const TURN_EVENT_CHANNEL_CAPACITY: usize = 256;

struct ActiveTurn {
    request_id: u64,
    tx: mpsc::Sender<Result<AgentEvent, AcpError>>,
}

#[derive(Default)]
struct ReaderState {
    pending_rpc: BTreeMap<u64, oneshot::Sender<Result<Value, AcpError>>>,
    active_turn: Option<ActiveTurn>,
}

/// Handle for consuming ordered [`AgentEvent`]s streamed by an in-flight ACP `session/prompt` turn.
pub struct PromptTurnHandle {
    rx: mpsc::Receiver<Result<AgentEvent, AcpError>>,
}

impl std::fmt::Debug for PromptTurnHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptTurnHandle").finish_non_exhaustive()
    }
}

impl PromptTurnHandle {
    /// Returns the next streamed [`AgentEvent`] (or transport/protocol error), or `None` once the
    /// turn finishes.
    pub async fn next_event(&mut self) -> Option<Result<AgentEvent, AcpError>> {
        self.rx.recv().await
    }

    /// Consumes the full turn stream until [`AgentEvent::TurnCompleted`], returning all ordered
    /// events and the terminal [`StopReason`].
    pub async fn collect_events(mut self) -> Result<(Vec<AgentEvent>, StopReason), AcpError> {
        let mut events = Vec::new();
        let mut stop_reason = None;

        while let Some(item) = self.rx.recv().await {
            let ev = item?;
            if let AgentEvent::TurnCompleted {
                stop_reason: reason,
            } = &ev
            {
                stop_reason = Some(*reason);
            }
            events.push(ev);
        }

        let Some(reason) = stop_reason else {
            return Err(AcpError::Protocol {
                reason: "ACP turn stream ended before TurnCompleted".to_string(),
            });
        };

        Ok((events, reason))
    }
}

/// Live stdio JSON-RPC 2.0 session connected to an external ACP agent subprocess.
pub struct AcpSession {
    profile_kind: AgentProfileKind,
    initialize: InitializeResult,
    session_id: String,
    limits: AcpLimits,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    shutdown_started: AtomicBool,
    initial_context_fingerprint: Option<String>,
    last_prompt_context_fingerprint: Mutex<Option<String>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    reader_state: Arc<Mutex<ReaderState>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    child: Mutex<Child>,
}

impl std::fmt::Debug for AcpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpSession")
            .field("profile_kind", &self.profile_kind)
            .field("session_id", &self.session_id)
            .field("initialize", &self.initialize)
            .finish_non_exhaustive()
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.reader_task.try_lock()
            && let Some(task) = guard.take()
        {
            task.abort();
        }
    }
}

impl AcpSession {
    /// Spawns the configured ACP agent directly via OS argv (no shell interpolation), performs the
    /// ACP `initialize` and `session/new` handshake, and returns a live [`AcpSession`].
    pub async fn spawn(
        profile: &AgentProfile,
        cwd: &Path,
        mcp_servers: Vec<McpServerConfig>,
    ) -> Result<Self, AcpError> {
        Self::spawn_with_context(profile, cwd, mcp_servers, None).await
    }

    /// Spawns the configured ACP agent directly via OS argv (no shell interpolation), performs the
    /// ACP `initialize` and `session/new` handshake (attaching optional [`RenderedSessionContext`]
    /// under `_meta.zondaContext`), and returns a live [`AcpSession`].
    pub async fn spawn_with_context(
        profile: &AgentProfile,
        cwd: &Path,
        mcp_servers: Vec<McpServerConfig>,
        initial_context: Option<&RenderedSessionContext>,
    ) -> Result<Self, AcpError> {
        profile.validate()?;
        for server in &mcp_servers {
            validate_mcp_server_config(server)?;
        }
        validate_no_traversal(cwd)?;
        let canonical_cwd = fs::canonicalize(cwd).map_err(|source| AcpError::Io {
            path: cwd.to_path_buf(),
            source,
        })?;
        if !canonical_cwd.is_dir() {
            return Err(AcpError::NotADirectory {
                path: canonical_cwd,
            });
        }

        let mut cmd = Command::new(&profile.program);
        cmd.args(&profile.args)
            .envs(&profile.env)
            .current_dir(&canonical_cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|source| AcpError::Io {
            path: profile.program.clone(),
            source,
        })?;

        let Some(stdin) = child.stdin.take() else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(AcpError::Protocol {
                reason: "failed to capture ACP child stdin pipe".to_string(),
            });
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(AcpError::Protocol {
                reason: "failed to capture ACP child stdout pipe".to_string(),
            });
        };

        let stdin_arc = Arc::new(Mutex::new(Some(stdin)));
        let reader_state = Arc::new(Mutex::new(ReaderState::default()));
        let closed = Arc::new(AtomicBool::new(false));

        let reader_state_bg = Arc::clone(&reader_state);
        let stdin_bg = Arc::clone(&stdin_arc);
        let closed_bg = Arc::clone(&closed);
        let limits = profile.limits;
        let reader_task = tokio::spawn(async move {
            run_stdout_reader(stdout, limits, reader_state_bg, stdin_bg, closed_bg).await;
        });

        let mut session = Self {
            profile_kind: profile.kind,
            initialize: InitializeResult {
                protocol_version: ACP_PROTOCOL_VERSION,
                agent_name: None,
                agent_version: None,
                supports_mcp_http: false,
            },
            session_id: String::new(),
            limits,
            next_id: AtomicU64::new(1),
            closed,
            shutdown_started: AtomicBool::new(false),
            initial_context_fingerprint: initial_context.map(|ctx| ctx.fingerprint.clone()),
            last_prompt_context_fingerprint: Mutex::new(None),
            stdin: stdin_arc,
            reader_state,
            reader_task: Mutex::new(Some(reader_task)),
            child: Mutex::new(child),
        };

        // 1. ACP `initialize` handshake.
        let init_params = json!({
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "clientInfo": {
                "name": "zonda",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "clientCapabilities": {}
        });
        let init_result = match session.send_rpc("initialize", init_params).await {
            Ok(val) => val,
            Err(err) => {
                let _ = session.close().await;
                return Err(err);
            }
        };

        let protocol_version = init_result
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(ACP_PROTOCOL_VERSION);
        let agent_info = init_result.get("agentInfo").and_then(Value::as_object);
        let agent_name = agent_info
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let agent_version = agent_info
            .and_then(|m| m.get("version"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let supports_mcp_http = init_result
            .get("agentCapabilities")
            .and_then(|caps| caps.get("mcpCapabilities"))
            .and_then(|mcp| mcp.get("http"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        session.initialize = InitializeResult {
            protocol_version,
            agent_name,
            agent_version,
            supports_mcp_http,
        };

        // 2. ACP `session/new` handshake (passing standard `mcpServers` list, omitting HTTP MCP
        //    entries unless the agent advertised `agentCapabilities.mcpCapabilities.http: true`).
        let negotiated_mcp_servers: Vec<McpServerConfig> = mcp_servers
            .into_iter()
            .filter(|server| match &server.transport {
                McpTransport::Http { .. } => session.initialize.supports_mcp_http,
                McpTransport::Stdio { .. } => true,
            })
            .collect();
        let mcp_servers_val = match serde_json::to_value(&negotiated_mcp_servers) {
            Ok(val) => val,
            Err(source) => {
                let _ = session.close().await;
                return Err(AcpError::MalformedJson { source });
            }
        };
        let mut new_params = json!({
            "cwd": canonical_cwd.to_string_lossy(),
            "mcpServers": mcp_servers_val,
        });
        if let Some(ctx) = initial_context {
            let ctx_val = match serde_json::to_value(ctx) {
                Ok(val) => val,
                Err(source) => {
                    let _ = session.close().await;
                    return Err(AcpError::MalformedJson { source });
                }
            };
            if let Some(obj) = new_params.as_object_mut() {
                obj.insert("_meta".to_string(), json!({ "zondaContext": ctx_val }));
            }
        }
        let new_result = match session.send_rpc("session/new", new_params).await {
            Ok(val) => val,
            Err(err) => {
                let _ = session.close().await;
                return Err(err);
            }
        };

        let Some(session_id) = new_result
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            let _ = session.close().await;
            return Err(AcpError::Protocol {
                reason: "ACP session/new response missing non-empty sessionId".to_string(),
            });
        };
        session.session_id = session_id;

        Ok(session)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn initialize_result(&self) -> &InitializeResult {
        &self.initialize
    }

    pub fn profile_kind(&self) -> AgentProfileKind {
        self.profile_kind
    }

    /// Returns the SHA-256 fingerprint of the initial session context sent in `session/new`, if any.
    pub fn initial_context_fingerprint(&self) -> Option<&str> {
        self.initial_context_fingerprint.as_deref()
    }

    /// Returns the SHA-256 fingerprint of the most recent context delivered in `session/prompt`.
    pub async fn last_delivered_context_fingerprint(&self) -> Option<String> {
        self.last_prompt_context_fingerprint.lock().await.clone()
    }

    /// Starts a new ACP `session/prompt` turn, returning a [`PromptTurnHandle`] that yields
    /// ordered [`AgentEvent`]s until completion or cancellation.
    pub async fn start_prompt(&self, prompt: &str) -> Result<PromptTurnHandle, AcpError> {
        self.start_prompt_with_context(prompt, None).await
    }

    /// Starts a new ACP `session/prompt` turn with optional [`RenderedSessionContext`].
    ///
    /// On the first turn of a session, or whenever `context.fingerprint` differs from the last
    /// delivered fingerprint (for example after a manual plugin/skill/Brand Kit `Reload`), this
    /// prepends a clearly tagged `session_context` text block to `params.prompt` and attaches
    /// `_meta.zondaContext` so both standard external ACP agents and Zonda-aware harnesses observe
    /// the refreshed context immediately.
    pub async fn start_prompt_with_context(
        &self,
        prompt: &str,
        context: Option<&RenderedSessionContext>,
    ) -> Result<PromptTurnHandle, AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::SessionClosed);
        }

        let mut prompt_blocks = Vec::with_capacity(2);
        let mut delivered_fingerprint: Option<String> = None;
        let mut meta_context: Option<Value> = None;

        if let Some(ctx) = context {
            let needs_delivery = {
                let last = self.last_prompt_context_fingerprint.lock().await;
                last.as_deref() != Some(ctx.fingerprint.as_str())
            };
            if needs_delivery {
                let ctx_val =
                    serde_json::to_value(ctx).map_err(|source| AcpError::MalformedJson { source })?;
                prompt_blocks.push(json!({
                    "type": "text",
                    "text": ctx.rendered_markdown,
                    "_meta": {
                        "zondaRole": SESSION_CONTEXT_PROMPT_ROLE,
                        "fingerprint": ctx.fingerprint,
                    }
                }));
                meta_context = Some(ctx_val);
                delivered_fingerprint = Some(ctx.fingerprint.clone());
            }
        }
        prompt_blocks.push(json!({ "type": "text", "text": prompt }));

        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut params = json!({
            "sessionId": self.session_id,
            "prompt": prompt_blocks,
        });
        if let Some(ctx_val) = meta_context
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("_meta".to_string(), json!({ "zondaContext": ctx_val }));
        }

        let mut msg = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "session/prompt",
            "params": params
        });
        let mut encoded_len = serde_json::to_vec(&msg)
            .map_err(|source| AcpError::MalformedJson { source })?
            .len();
        if encoded_len > self.limits.max_message_bytes && delivered_fingerprint.is_some() {
            // Preserve the user prompt by omitting optional session context when the combined
            // message exceeds wire limits; leave `delivered_fingerprint = None` so context is
            // retried on a subsequent turn once wire headroom allows.
            msg = json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "method": "session/prompt",
                "params": {
                    "sessionId": self.session_id,
                    "prompt": [
                        { "type": "text", "text": prompt }
                    ]
                }
            });
            delivered_fingerprint = None;
            encoded_len = serde_json::to_vec(&msg)
                .map_err(|source| AcpError::MalformedJson { source })?
                .len();
        }
        if encoded_len > self.limits.max_message_bytes {
            return Err(AcpError::MessageTooLarge {
                actual: encoded_len,
                max: self.limits.max_message_bytes,
            });
        }

        let (tx, rx) = mpsc::channel(TURN_EVENT_CHANNEL_CAPACITY);

        {
            let mut state = self.reader_state.lock().await;
            if self.closed.load(Ordering::Acquire) {
                return Err(AcpError::SessionClosed);
            }
            if state.active_turn.is_some() {
                return Err(AcpError::TurnInProgress);
            }
            state.active_turn = Some(ActiveTurn { request_id, tx });
        }

        if let Err(err) = write_json_line(&self.stdin, &msg).await {
            let mut state = self.reader_state.lock().await;
            if state
                .active_turn
                .as_ref()
                .is_some_and(|t| t.request_id == request_id)
            {
                state.active_turn = None;
            }
            if self.closed.load(Ordering::Acquire) || is_broken_pipe(&err) {
                self.closed.store(true, Ordering::Release);
                return Err(AcpError::SessionClosed);
            }
            return Err(err);
        }

        if let Some(fp) = delivered_fingerprint {
            let mut last = self.last_prompt_context_fingerprint.lock().await;
            *last = Some(fp);
        }

        Ok(PromptTurnHandle { rx })
    }

    /// Sends an ACP `session/cancel` notification for the active session without blocking on an
    /// in-flight prompt turn.
    pub async fn cancel(&self) -> Result<(), AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::SessionClosed);
        }
        let msg = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": {
                "sessionId": self.session_id
            }
        });
        match write_json_line(&self.stdin, &msg).await {
            Ok(()) => Ok(()),
            Err(err) if self.closed.load(Ordering::Acquire) || is_broken_pipe(&err) => {
                self.closed.store(true, Ordering::Release);
                Err(AcpError::SessionClosed)
            }
            Err(err) => Err(err),
        }
    }

    /// Cleanly cancels any active turn, closes child stdin, waits up to `shutdown_grace_ms` for
    /// graceful exit, terminates/reaps the subprocess, and fails any remaining waiters so turn
    /// consumers always observe termination.
    pub async fn shutdown(&self) -> Result<(), AcpError> {
        self.closed.store(true, Ordering::Release);
        if self.shutdown_started.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        // Best-effort cancel if a turn is active and session_id was established.
        let has_active_turn = {
            let state = self.reader_state.lock().await;
            state.active_turn.is_some()
        };
        if has_active_turn && !self.session_id.is_empty() {
            let cancel_msg = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": self.session_id }
            });
            let _ = write_json_line(&self.stdin, &cancel_msg).await;
        }

        // Close stdin so well-behaved ACP subprocesses observe EOF and exit cleanly.
        {
            let mut guard = self.stdin.lock().await;
            if let Some(mut stdin) = guard.take() {
                let _ = stdin.shutdown().await;
            }
        }

        let grace = Duration::from_millis(self.limits.shutdown_grace_ms);
        {
            let mut child = self.child.lock().await;
            let exited = tokio::time::timeout(grace, child.wait()).await;
            if exited.is_err() {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }

        let maybe_task = {
            let mut guard = self.reader_task.lock().await;
            guard.take()
        };
        if let Some(task) = maybe_task {
            task.abort();
            let _ = task.await;
        }

        // Fail any active turn or pending RPC that outlived the aborted reader task so
        // `PromptTurnHandle::next_event` always resolves and reaches terminal persistence.
        fail_all_waiters(&self.reader_state, || AcpError::SessionClosed).await;
        Ok(())
    }

    /// Consumes the session handle and performs a clean shutdown/reap of the ACP subprocess.
    pub async fn close(self) -> Result<(), AcpError> {
        self.shutdown().await
    }

    async fn send_rpc(&self, method: &str, params: Value) -> Result<Value, AcpError> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params
        });
        let encoded_len = serde_json::to_vec(&msg)
            .map_err(|source| AcpError::MalformedJson { source })?
            .len();
        if encoded_len > self.limits.max_message_bytes {
            return Err(AcpError::MessageTooLarge {
                actual: encoded_len,
                max: self.limits.max_message_bytes,
            });
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.reader_state.lock().await;
            state.pending_rpc.insert(request_id, tx);
        }

        let deadline = tokio::time::Instant::now() + HANDSHAKE_TIMEOUT;
        match tokio::time::timeout_at(deadline, write_json_line(&self.stdin, &msg)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let mut state = self.reader_state.lock().await;
                state.pending_rpc.remove(&request_id);
                return Err(err);
            }
            Err(_) => {
                let mut state = self.reader_state.lock().await;
                state.pending_rpc.remove(&request_id);
                return Err(AcpError::Protocol {
                    reason: format!("timed out writing ACP `{method}` request"),
                });
            }
        }

        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(AcpError::SessionClosed),
            Err(_) => {
                let mut state = self.reader_state.lock().await;
                state.pending_rpc.remove(&request_id);
                Err(AcpError::Protocol {
                    reason: format!("timed out waiting for ACP `{method}` response"),
                })
            }
        }
    }
}

async fn write_json_line(
    stdin_lock: &Mutex<Option<ChildStdin>>,
    msg: &Value,
) -> Result<(), AcpError> {
    let mut bytes = serde_json::to_vec(msg).map_err(|source| AcpError::MalformedJson { source })?;
    bytes.push(b'\n');

    let mut guard = stdin_lock.lock().await;
    let Some(stdin) = guard.as_mut() else {
        return Err(AcpError::SessionClosed);
    };
    stdin.write_all(&bytes).await.map_err(|source| AcpError::Io {
        path: std::path::PathBuf::from("<acp-stdin>"),
        source,
    })?;
    stdin.flush().await.map_err(|source| AcpError::Io {
        path: std::path::PathBuf::from("<acp-stdin>"),
        source,
    })?;
    Ok(())
}

fn is_broken_pipe(err: &AcpError) -> bool {
    matches!(
        err,
        AcpError::Io { source, .. }
            if matches!(
                source.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof
            )
    )
}

struct ClosedOnDrop(Arc<AtomicBool>);

impl Drop for ClosedOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn run_stdout_reader(
    stdout: tokio::process::ChildStdout,
    limits: AcpLimits,
    state: Arc<Mutex<ReaderState>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    closed: Arc<AtomicBool>,
) {
    let _closed_guard = ClosedOnDrop(Arc::clone(&closed));
    let mut reader = BufReader::new(stdout);

    loop {
        match read_bounded_line(&mut reader, limits.max_message_bytes).await {
            Ok(None) => {
                closed.store(true, Ordering::Release);
                fail_all_waiters(&state, || AcpError::SessionClosed).await;
                break;
            }
            Ok(Some(line)) => {
                if line.is_empty() {
                    continue;
                }
                if let Err(err) = validate_json_depth(&line, limits.max_json_depth) {
                    closed.store(true, Ordering::Release);
                    fail_all_waiters(&state, || match &err {
                        AcpError::NestingTooDeep { max_depth } => AcpError::NestingTooDeep {
                            max_depth: *max_depth,
                        },
                        other => AcpError::Protocol {
                            reason: other.to_string(),
                        },
                    })
                    .await;
                    break;
                }

                let text = match std::str::from_utf8(&line) {
                    Ok(t) => t,
                    Err(source) => {
                        closed.store(true, Ordering::Release);
                        fail_all_waiters(&state, || AcpError::InvalidUtf8 { source }).await;
                        break;
                    }
                };

                let value: Value = match serde_json::from_str(text) {
                    Ok(v) => v,
                    Err(source) => {
                        closed.store(true, Ordering::Release);
                        let msg = source.to_string();
                        // Preserve structured MalformedJson on the primary waiter.
                        let (turn_tx, rpcs) = take_all_waiters(&state).await;
                        if let Some(tx) = turn_tx {
                            let _ = tx.send(Err(AcpError::MalformedJson { source })).await;
                            for rpc_tx in rpcs {
                                let _ = rpc_tx.send(Err(AcpError::Protocol {
                                    reason: format!("malformed JSON from ACP agent: {msg}"),
                                }));
                            }
                        } else {
                            let mut source_opt = Some(source);
                            for rpc_tx in rpcs {
                                let err = match source_opt.take() {
                                    Some(s) => AcpError::MalformedJson { source: s },
                                    None => AcpError::Protocol {
                                        reason: format!("malformed JSON from ACP agent: {msg}"),
                                    },
                                };
                                let _ = rpc_tx.send(Err(err));
                            }
                        }
                        break;
                    }
                };

                handle_incoming_json(value, &state, &stdin).await;
            }
            Err(AcpError::MessageTooLarge { actual, max }) => {
                closed.store(true, Ordering::Release);
                fail_all_waiters(&state, || AcpError::MessageTooLarge { actual, max }).await;
                break;
            }
            Err(err) => {
                closed.store(true, Ordering::Release);
                let reason = err.to_string();
                fail_all_waiters(&state, || AcpError::Protocol {
                    reason: reason.clone(),
                })
                .await;
                break;
            }
        }
    }
}

async fn handle_incoming_json(
    value: Value,
    state: &Arc<Mutex<ReaderState>>,
    stdin: &Arc<Mutex<Option<ChildStdin>>>,
) {
    let Some(obj) = value.as_object() else {
        return;
    };

    if let Some(method) = obj.get("method").and_then(Value::as_str) {
        if method == "session/update" {
            if let Some(update) = obj.get("params").and_then(|p| p.get("update"))
                && let Some(event) = parse_session_update(update)
            {
                let turn_tx = {
                    let guard = state.lock().await;
                    guard.active_turn.as_ref().map(|t| t.tx.clone())
                };
                if let Some(tx) = turn_tx {
                    let _ = tx.send(Ok(event)).await;
                }
            }
            return;
        }

        // If the external agent sends a client-bound JSON-RPC request (with an `id`), return
        // standard JSON-RPC Method Not Found (-32601) so the agent never deadlocks.
        if let Some(req_id) = obj.get("id") {
            let reply = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("unsupported client method `{method}`")
                }
            });
            let _ = write_json_line(stdin, &reply).await;
        }
        return;
    }

    if let Some(resp_id) = obj.get("id").and_then(Value::as_u64) {
        let rpc_err = obj.get("error").map(|err_val| {
            let code = err_val
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(-32000);
            let message = err_val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown ACP error")
                .to_string();
            AcpError::RpcError { code, message }
        });

        let maybe_turn = {
            let mut guard = state.lock().await;
            if guard
                .active_turn
                .as_ref()
                .is_some_and(|t| t.request_id == resp_id)
            {
                guard.active_turn.take()
            } else {
                None
            }
        };

        if let Some(turn) = maybe_turn {
            match rpc_err {
                Some(err) => {
                    let _ = turn.tx.send(Err(err)).await;
                }
                None => {
                    let stop_reason = parse_stop_reason(
                        obj.get("result")
                            .and_then(|r| r.get("stopReason"))
                            .and_then(Value::as_str),
                    );
                    let _ = turn
                        .tx
                        .send(Ok(AgentEvent::TurnCompleted { stop_reason }))
                        .await;
                }
            }
            return;
        }

        let maybe_rpc = {
            let mut guard = state.lock().await;
            guard.pending_rpc.remove(&resp_id)
        };
        if let Some(tx) = maybe_rpc {
            match rpc_err {
                Some(err) => {
                    let _ = tx.send(Err(err));
                }
                None => {
                    let result = obj.get("result").cloned().unwrap_or(Value::Null);
                    let _ = tx.send(Ok(result));
                }
            }
        }
    }
}

async fn take_all_waiters(
    state: &Arc<Mutex<ReaderState>>,
) -> (
    Option<mpsc::Sender<Result<AgentEvent, AcpError>>>,
    Vec<oneshot::Sender<Result<Value, AcpError>>>,
) {
    let mut guard = state.lock().await;
    let turn_tx = guard.active_turn.take().map(|t| t.tx);
    let rpcs: Vec<_> = std::mem::take(&mut guard.pending_rpc)
        .into_values()
        .collect();
    (turn_tx, rpcs)
}

async fn fail_all_waiters<F>(state: &Arc<Mutex<ReaderState>>, make_err: F)
where
    F: Fn() -> AcpError,
{
    let (turn_tx, rpcs) = take_all_waiters(state).await;
    if let Some(tx) = turn_tx {
        let _ = tx.send(Err(make_err())).await;
    }
    for rpc_tx in rpcs {
        let _ = rpc_tx.send(Err(make_err()));
    }
}

/// Reads a single newline-delimited frame while enforcing `max_bytes` strictly BEFORE growing
/// the buffer beyond `max_bytes`, preventing unbounded allocation from hostile subprocess output.
async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, AcpError> {
    let mut line = Vec::new();
    let mut saw_any = false;

    loop {
        let available = reader.fill_buf().await.map_err(|source| AcpError::Io {
            path: std::path::PathBuf::from("<acp-stdout>"),
            source,
        })?;

        if available.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }

        saw_any = true;
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = available.get(..nl_pos).unwrap_or_default();
            let next_len = line.len().saturating_add(chunk.len());
            if next_len > max_bytes {
                reader.consume(nl_pos.saturating_add(1));
                return Err(AcpError::MessageTooLarge {
                    actual: next_len,
                    max: max_bytes,
                });
            }
            line.extend_from_slice(chunk);
            reader.consume(nl_pos.saturating_add(1));
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }

        let avail_len = available.len();
        let next_len = line.len().saturating_add(avail_len);
        if next_len > max_bytes {
            reader.consume(avail_len);
            return Err(AcpError::MessageTooLarge {
                actual: next_len,
                max: max_bytes,
            });
        }
        line.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_bounded_line_rejects_oversize_without_oom() {
        let data = vec![b'a'; 100];
        let mut cursor = std::io::Cursor::new(data);
        let err = read_bounded_line(&mut cursor, 32)
            .await
            .expect_err("must reject line > 32 bytes");
        assert!(matches!(
            err,
            AcpError::MessageTooLarge {
                actual: 100,
                max: 32
            }
        ));
    }

    #[tokio::test]
    async fn read_bounded_line_handles_crlf_and_eof() {
        let mut cursor = std::io::Cursor::new(b"{\"a\":1}\r\n{\"b\":2}\n".to_vec());
        let first = read_bounded_line(&mut cursor, 64)
            .await
            .expect("first")
            .expect("some");
        assert_eq!(first, b"{\"a\":1}");
        let second = read_bounded_line(&mut cursor, 64)
            .await
            .expect("second")
            .expect("some");
        assert_eq!(second, b"{\"b\":2}");
        assert!(read_bounded_line(&mut cursor, 64).await.expect("eof").is_none());
    }
}
