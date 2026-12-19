use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::attachment::PromptContentBlock;
use crate::bounds::{
    AcpLimits, MAX_ATTACHMENTS_PER_PROMPT, MAX_CONFIG_ID_BYTES, validate_json_depth,
    validate_no_traversal,
};
use crate::context::{RenderedSessionContext, SESSION_CONTEXT_PROMPT_ROLE};
use crate::error::AcpError;
use crate::host::validate_mcp_server_config;
use crate::permission::{
    MAX_PENDING_PERMISSIONS, PermissionDecision, TurnItem, parse_permission_request,
};
use crate::profile::{AgentProfile, AgentProfileKind, McpServerConfig, McpTransport};
use crate::protocol::{
    ACP_PROTOCOL_VERSION, AgentEvent, InitializeResult, PromptCapabilities, StopReason,
    parse_session_update, parse_stop_reason,
};
use crate::session_config::{SessionConfigMechanism, SessionConfigState};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const TURN_EVENT_CHANNEL_CAPACITY: usize = 256;
/// How much of the agent's stderr is kept to explain a failed startup.
const STDERR_TAIL_BYTES: usize = 4096;
/// How long a failed startup waits for the agent's last stderr output to arrive.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(300);
/// Bounds on the stderr excerpt quoted in [`AcpError::AgentExited`].
const STARTUP_DETAIL_MAX_LINES: usize = 3;
const STARTUP_DETAIL_MAX_CHARS: usize = 400;

struct ActiveTurn {
    request_id: u64,
    tx: mpsc::Sender<Result<TurnItem, AcpError>>,
}

/// A permission request the agent is waiting on: the JSON-RPC id to answer and the option ids
/// it offered, which are the only ones accepted back.
struct PendingPermission {
    rpc_id: Value,
    option_ids: Vec<String>,
}

#[derive(Default)]
struct ReaderState {
    pending_rpc: BTreeMap<u64, oneshot::Sender<Result<Value, AcpError>>>,
    active_turn: Option<ActiveTurn>,
    pending_permissions: BTreeMap<String, PendingPermission>,
    next_permission: u64,
    session_config: SessionConfigState,
}

/// Handle for consuming the ordered [`TurnItem`]s streamed by an in-flight ACP `session/prompt`
/// turn: what the agent did, and what it asks permission for.
pub struct PromptTurnHandle {
    rx: mpsc::Receiver<Result<TurnItem, AcpError>>,
    reader_state: Arc<Mutex<ReaderState>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

impl std::fmt::Debug for PromptTurnHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptTurnHandle").finish_non_exhaustive()
    }
}

impl PromptTurnHandle {
    /// Returns the next streamed [`TurnItem`] (or transport/protocol error), or `None` once the
    /// turn finishes. A [`TurnItem::Permission`] leaves the agent waiting until
    /// [`AcpSession::respond_permission`] answers it or the turn is cancelled.
    pub async fn next_item(&mut self) -> Option<Result<TurnItem, AcpError>> {
        self.rx.recv().await
    }

    /// Returns the next streamed [`AgentEvent`] (or transport/protocol error), or `None` once the
    /// turn finishes. A caller that reads only events has nobody to ask, so any permission the
    /// agent requests meanwhile is declined.
    pub async fn next_event(&mut self) -> Option<Result<AgentEvent, AcpError>> {
        loop {
            match self.rx.recv().await? {
                Ok(TurnItem::Event(event)) => return Some(Ok(event)),
                Ok(TurnItem::Permission(request)) => {
                    let _ = answer_permission(
                        &self.reader_state,
                        &self.stdin,
                        &request.request_id,
                        &PermissionDecision::Cancelled,
                    )
                    .await;
                }
                Err(err) => return Some(Err(err)),
            }
        }
    }

    /// Consumes the full turn stream until [`AgentEvent::TurnCompleted`], returning all ordered
    /// events and the terminal [`StopReason`].
    pub async fn collect_events(mut self) -> Result<(Vec<AgentEvent>, StopReason), AcpError> {
        let mut events = Vec::new();
        let mut stop_reason = None;

        while let Some(item) = self.next_event().await {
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
    config_mutation: Mutex<()>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    reader_state: Arc<Mutex<ReaderState>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    stderr_task: Mutex<Option<JoinHandle<()>>>,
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
        if let Ok(mut guard) = self.stderr_task.try_lock()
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
            .stderr(Stdio::piped())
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

        // stderr is drained for the whole session so a chatty agent never blocks on a full
        // pipe; only its tail is kept, to explain a startup that fails.
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_task = child.stderr.take().map(|stderr| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                run_stderr_drain(stderr, tail).await;
            })
        });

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
                prompt_capabilities: PromptCapabilities::default(),
            },
            session_id: String::new(),
            limits,
            next_id: AtomicU64::new(1),
            closed,
            shutdown_started: AtomicBool::new(false),
            initial_context_fingerprint: initial_context.map(|ctx| ctx.fingerprint.clone()),
            last_prompt_context_fingerprint: Mutex::new(None),
            config_mutation: Mutex::new(()),
            stdin: stdin_arc,
            reader_state,
            reader_task: Mutex::new(Some(reader_task)),
            stderr_tail,
            stderr_task: Mutex::new(stderr_task),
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
                let err = session.explain_startup_failure(err, &profile.program).await;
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
        let prompt_capabilities = parse_prompt_capabilities(&init_result);

        session.initialize = InitializeResult {
            protocol_version,
            agent_name,
            agent_version,
            supports_mcp_http,
            prompt_capabilities,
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
                let err = session.explain_startup_failure(err, &profile.program).await;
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
        let initial_config = SessionConfigState::parse_from_session_new(&new_result);
        {
            let mut state = session.reader_state.lock().await;
            state.session_config = initial_config;
        }

        Ok(session)
    }

    /// Returns a snapshot of the latest session configuration options reported by the agent.
    pub async fn session_config(&self) -> SessionConfigState {
        let state = self.reader_state.lock().await;
        state.session_config.clone()
    }

    /// Returns the resource limits this session enforces on outbound and inbound messages.
    pub fn limits(&self) -> AcpLimits {
        self.limits
    }

    /// Sets a session configuration option (modern `configOptions` or legacy `models`/`modes`),
    /// validating the option and value against the agent's advertised choices first, and returns
    /// the refreshed session config snapshot.
    pub async fn set_config_option(
        &self,
        config_id: &str,
        value: &str,
    ) -> Result<SessionConfigState, AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::SessionClosed);
        }
        let _mutation_guard = self.config_mutation.lock().await;
        if config_id.is_empty() || config_id.len() > MAX_CONFIG_ID_BYTES {
            return Err(AcpError::InvalidConfigOption {
                reason: "config option ID is empty or exceeds maximum length".to_string(),
            });
        }
        if value.is_empty() || value.len() > MAX_CONFIG_ID_BYTES {
            return Err(AcpError::InvalidConfigOption {
                reason: "config option value is empty or exceeds maximum length".to_string(),
            });
        }

        let current = self.session_config().await;
        let Some(option) = current.find_option(config_id) else {
            return Err(AcpError::InvalidConfigOption {
                reason: format!("unknown config option `{config_id}`"),
            });
        };
        if option.options.is_empty()
            || !option.options.iter().any(|choice| choice.value == value)
        {
            return Err(AcpError::InvalidConfigOption {
                reason: format!("value `{value}` is not offered for config option `{config_id}`"),
            });
        }

        let (method, params) = match option.mechanism {
            SessionConfigMechanism::ConfigOption => (
                "session/set_config_option",
                json!({
                    "sessionId": self.session_id,
                    "configId": config_id,
                    "value": value,
                }),
            ),
            SessionConfigMechanism::LegacyModel => (
                "session/set_model",
                json!({
                    "sessionId": self.session_id,
                    "modelId": value,
                }),
            ),
            SessionConfigMechanism::LegacyMode => (
                "session/set_mode",
                json!({
                    "sessionId": self.session_id,
                    "modeId": value,
                }),
            ),
        };

        let result = self.send_rpc(method, params).await?;
        if let Some(config_options) = result.get("configOptions")
            && !config_options.is_array()
        {
            return Err(AcpError::Protocol {
                reason: "ACP session config response had non-array configOptions".to_string(),
            });
        }

        // Apply the response to the latest cached state under one lock so a notification or
        // concurrent config read cannot be clobbered by a stale pre-RPC snapshot.
        let mut state = self.reader_state.lock().await;
        let mut next = state.session_config.clone();
        if let Some(config_options) = result.get("configOptions") {
            next = SessionConfigState {
                options: SessionConfigState::parse_config_options_array(config_options),
            };
        } else if result.get("models").is_some() || result.get("modes").is_some() {
            let parsed = SessionConfigState::parse_from_session_new(&result);
            merge_config_state(&mut next, parsed);
        }
        apply_selected_value(&mut next, config_id, value);
        state.session_config = next.clone();
        drop(state);
        Ok(next)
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
        let blocks = vec![PromptContentBlock::Text {
            text: prompt.to_string(),
        }];
        self.start_prompt_blocks_with_limit(
            blocks,
            context,
            self.limits.max_outbound_prompt_bytes,
        )
        .await
    }

    /// Starts a new ACP `session/prompt` turn with pre-built [`PromptContentBlock`]s (text,
    /// capability-gated images/audio/resources/resource links) and optional
    /// [`RenderedSessionContext`]. Enforces [`crate::AcpLimits::max_outbound_prompt_bytes`]
    /// (default 16 MiB) while inbound transport frames remain capped by `max_message_bytes`.
    pub async fn start_prompt_blocks_with_context(
        &self,
        blocks: Vec<PromptContentBlock>,
        context: Option<&RenderedSessionContext>,
    ) -> Result<PromptTurnHandle, AcpError> {
        self.start_prompt_blocks_with_limit(
            blocks,
            context,
            self.limits.max_outbound_prompt_bytes,
        )
        .await
    }

    async fn start_prompt_blocks_with_limit(
        &self,
        blocks: Vec<PromptContentBlock>,
        context: Option<&RenderedSessionContext>,
        outbound_limit: usize,
    ) -> Result<PromptTurnHandle, AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::SessionClosed);
        }

        let attachment_count = blocks
            .iter()
            .filter(|block| !matches!(block, PromptContentBlock::Text { .. }))
            .count();
        if attachment_count > MAX_ATTACHMENTS_PER_PROMPT {
            return Err(AcpError::AttachmentRejected {
                reason: format!(
                    "prompt has {attachment_count} attachments, exceeding maximum of {MAX_ATTACHMENTS_PER_PROMPT}"
                ),
            });
        }

        // Cheap lower-bound preflight before cloning/serializing giant inline payloads: JSON
        // wire encoding is always at least the raw string payload byte sum plus envelope.
        let payload_lower_bound = blocks
            .iter()
            .fold(0usize, |total, block| {
                let block_bytes = match block {
                    PromptContentBlock::Text { text } => text.len(),
                    PromptContentBlock::Image {
                        data_base64,
                        mime_type,
                        uri,
                    } => data_base64
                        .len()
                        .saturating_add(mime_type.len())
                        .saturating_add(uri.as_ref().map_or(0, String::len)),
                    PromptContentBlock::Audio {
                        data_base64,
                        mime_type,
                    } => data_base64.len().saturating_add(mime_type.len()),
                    PromptContentBlock::Resource {
                        uri,
                        mime_type,
                        text,
                    } => uri
                        .len()
                        .saturating_add(mime_type.as_ref().map_or(0, String::len))
                        .saturating_add(text.len()),
                    PromptContentBlock::ResourceLink {
                        uri,
                        name,
                        mime_type,
                        description,
                        ..
                    } => uri
                        .len()
                        .saturating_add(name.len())
                        .saturating_add(mime_type.as_ref().map_or(0, String::len))
                        .saturating_add(description.as_ref().map_or(0, String::len)),
                };
                total.saturating_add(block_bytes)
            });
        if payload_lower_bound > outbound_limit {
            return Err(AcpError::MessageTooLarge {
                actual: payload_lower_bound,
                max: outbound_limit,
            });
        }

        let user_blocks: Vec<Value> = blocks
            .iter()
            .map(PromptContentBlock::to_acp_json)
            .collect();
        let mut prompt_blocks = Vec::with_capacity(user_blocks.len().saturating_add(1));
        let mut delivered_fingerprint: Option<String> = None;

        if let Some(ctx) = context {
            let needs_delivery = {
                let last = self.last_prompt_context_fingerprint.lock().await;
                last.as_deref() != Some(ctx.fingerprint.as_str())
            };
            if needs_delivery {
                prompt_blocks.push(json!({
                    "type": "text",
                    "text": ctx.rendered_markdown,
                    "_meta": {
                        "zondaRole": SESSION_CONTEXT_PROMPT_ROLE,
                        "fingerprint": ctx.fingerprint,
                    }
                }));
                delivered_fingerprint = Some(ctx.fingerprint.clone());
            }
        }
        prompt_blocks.extend(user_blocks.iter().cloned());

        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut params = json!({
            "sessionId": self.session_id,
            "prompt": prompt_blocks,
        });
        if delivered_fingerprint.is_some()
            && let Some(ctx) = context
            && let Some(obj) = params.as_object_mut()
        {
            let ctx_val =
                serde_json::to_value(ctx).map_err(|source| AcpError::MalformedJson { source })?;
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
        if encoded_len > outbound_limit && delivered_fingerprint.is_some() {
            // Preserve the user prompt by omitting optional session context when the combined
            // message exceeds wire limits; leave `delivered_fingerprint = None` so context is
            // retried on a subsequent turn once wire headroom allows.
            msg = json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "method": "session/prompt",
                "params": {
                    "sessionId": self.session_id,
                    "prompt": user_blocks,
                }
            });
            delivered_fingerprint = None;
            encoded_len = serde_json::to_vec(&msg)
                .map_err(|source| AcpError::MalformedJson { source })?
                .len();
        }
        if encoded_len > outbound_limit {
            return Err(AcpError::MessageTooLarge {
                actual: encoded_len,
                max: outbound_limit,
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

        Ok(PromptTurnHandle {
            rx,
            reader_state: Arc::clone(&self.reader_state),
            stdin: Arc::clone(&self.stdin),
        })
    }

    /// Answers a [`TurnItem::Permission`] the agent is waiting on. Only an option the request
    /// itself offered is accepted; a request that was already answered, or whose turn has
    /// ended, is [`AcpError::UnknownPermissionRequest`].
    pub async fn respond_permission(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Result<(), AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::SessionClosed);
        }
        match answer_permission(&self.reader_state, &self.stdin, request_id, decision).await {
            Err(err) if is_broken_pipe(&err) => {
                self.closed.store(true, Ordering::Release);
                Err(AcpError::SessionClosed)
            }
            other => other,
        }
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
            Ok(()) => {
                // A cancelled turn leaves no question open: the protocol has the client answer
                // every permission request still waiting as cancelled.
                decline_pending_permissions(&self.reader_state, &self.stdin).await;
                Ok(())
            }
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
        let maybe_stderr_task = {
            let mut guard = self.stderr_task.lock().await;
            guard.take()
        };
        if let Some(task) = maybe_stderr_task {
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

    /// Turns "the agent went away during the handshake" into an error that says why, quoting
    /// the last lines the agent wrote to stderr. Any other error is returned unchanged.
    async fn explain_startup_failure(&self, err: AcpError, program: &Path) -> AcpError {
        if !(matches!(err, AcpError::SessionClosed) || is_broken_pipe(&err)) {
            return err;
        }

        // The agent has exited, so its stderr reaches EOF almost at once; wait briefly for the
        // drain task to collect what it wrote last.
        let maybe_task = {
            let mut guard = self.stderr_task.lock().await;
            guard.take()
        };
        if let Some(mut task) = maybe_task
            && tokio::time::timeout(STDERR_DRAIN_GRACE, &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }

        let tail = self.stderr_tail.lock().await.clone();
        let mut detail = summarize_stderr_tail(&tail);
        if detail.is_empty() {
            detail = "it wrote no error output".to_string();
        }
        AcpError::AgentExited {
            program: program.to_path_buf(),
            detail,
        }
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

/// Writes `decision` to the agent as the answer to `request_id` and forgets the request.
async fn answer_permission(
    state: &Mutex<ReaderState>,
    stdin: &Mutex<Option<ChildStdin>>,
    request_id: &str,
    decision: &PermissionDecision,
) -> Result<(), AcpError> {
    let rpc_id = {
        let mut guard = state.lock().await;
        let Some(pending) = guard.pending_permissions.get(request_id) else {
            return Err(AcpError::UnknownPermissionRequest {
                request_id: request_id.to_string(),
            });
        };
        if let PermissionDecision::Selected { option_id } = decision
            && !pending.option_ids.iter().any(|offered| offered == option_id)
        {
            return Err(AcpError::PermissionOptionNotOffered {
                option_id: option_id.clone(),
            });
        }
        guard
            .pending_permissions
            .remove(request_id)
            .map(|pending| pending.rpc_id)
    };
    let Some(rpc_id) = rpc_id else {
        return Ok(());
    };
    write_permission_result(stdin, &rpc_id, decision).await
}

async fn write_permission_result(
    stdin: &Mutex<Option<ChildStdin>>,
    rpc_id: &Value,
    decision: &PermissionDecision,
) -> Result<(), AcpError> {
    let reply = json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": decision.to_rpc_result(),
    });
    write_json_line(stdin, &reply).await
}

/// Answers every permission request still waiting as cancelled.
async fn decline_pending_permissions(
    state: &Mutex<ReaderState>,
    stdin: &Mutex<Option<ChildStdin>>,
) {
    let pending = {
        let mut guard = state.lock().await;
        std::mem::take(&mut guard.pending_permissions)
    };
    for waiting in pending.into_values() {
        let _ = write_permission_result(stdin, &waiting.rpc_id, &PermissionDecision::Cancelled)
            .await;
    }
}

fn parse_prompt_capabilities(init_result: &Value) -> PromptCapabilities {
    let Some(caps) = init_result
        .get("agentCapabilities")
        .and_then(|caps| caps.get("promptCapabilities"))
    else {
        return PromptCapabilities::default();
    };
    PromptCapabilities {
        image: caps.get("image").and_then(Value::as_bool).unwrap_or(false),
        audio: caps.get("audio").and_then(Value::as_bool).unwrap_or(false),
        embedded_context: caps
            .get("embeddedContext")
            .or_else(|| caps.get("embedded_context"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn merge_config_state(existing: &mut SessionConfigState, incoming: SessionConfigState) {
    for option in incoming.options {
        if let Some(slot) = existing
            .options
            .iter_mut()
            .find(|current| current.id == option.id)
        {
            *slot = option;
            continue;
        }
        let is_synthetic_legacy = matches!(
            option.mechanism,
            SessionConfigMechanism::LegacyModel | SessionConfigMechanism::LegacyMode
        );
        if is_synthetic_legacy
            && let Some(slot) = existing
                .options
                .iter_mut()
                .find(|current| current.category == option.category)
        {
            *slot = option;
            continue;
        }
        if existing.options.len() < crate::bounds::MAX_CONFIG_OPTIONS {
            existing.options.push(option);
        }
    }
}

fn apply_selected_value(state: &mut SessionConfigState, config_id: &str, value: &str) {
    let Some(option) = state
        .options
        .iter_mut()
        .find(|option| option.id == config_id)
    else {
        return;
    };
    if option.options.iter().any(|choice| choice.value == value) {
        option.current_value = value.to_string();
    }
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

/// Reads the agent's stderr to EOF, keeping only the last [`STDERR_TAIL_BYTES`].
async fn run_stderr_drain(mut stderr: ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 1024];
    loop {
        let read = match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let Some(bytes) = chunk.get(..read) else {
            break;
        };
        let mut guard = tail.lock().await;
        guard.extend_from_slice(bytes);
        let excess = guard.len().saturating_sub(STDERR_TAIL_BYTES);
        if excess > 0 {
            guard.drain(..excess);
        }
    }
}

/// Reduces raw stderr bytes to a short single-line excerpt safe to show a person: the last
/// few non-empty lines, with terminal escape sequences and control characters removed.
pub(crate) fn summarize_stderr_tail(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut lines: Vec<String> = text
        .lines()
        .map(strip_terminal_noise)
        .filter(|line| !line.is_empty())
        .collect();
    let keep_from = lines.len().saturating_sub(STARTUP_DETAIL_MAX_LINES);
    let mut detail = lines.split_off(keep_from).join(" · ");
    if detail.chars().count() > STARTUP_DETAIL_MAX_CHARS {
        detail = detail.chars().take(STARTUP_DETAIL_MAX_CHARS).collect();
        detail.push('…');
    }
    detail
}

/// Drops ANSI escape sequences and control characters from one line and trims it.
fn strip_terminal_noise(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            // CSI sequence: ESC [ parameters, ended by a byte in '@'..='~'.
            if chars.peek() == Some(&'[') {
                chars.next();
                for seq_ch in chars.by_ref() {
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out.trim().to_string()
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
                    let mut guard = state.lock().await;
                    match &event {
                        AgentEvent::ConfigOptionsUpdated { config } => {
                            if SessionConfigState::update_replaces_config(update) {
                                guard.session_config = config.clone();
                            } else {
                                merge_config_state(&mut guard.session_config, config.clone());
                            }
                        }
                        AgentEvent::CurrentModeUpdated { mode_id } => {
                            guard
                                .session_config
                                .apply_current_mode_update(mode_id);
                        }
                        _ => {}
                    }
                    guard.active_turn.as_ref().map(|t| t.tx.clone())
                };
                if let Some(tx) = turn_tx {
                    let _ = tx.send(Ok(TurnItem::Event(event))).await;
                }
            }
            return;
        }

        if method == "session/request_permission"
            && let Some(req_id) = obj.get("id")
        {
            handle_permission_request(req_id, obj.get("params"), state, stdin).await;
            return;
        }

        // If the external agent sends any other client-bound JSON-RPC request (with an `id`),
        // return standard JSON-RPC Method Not Found (-32601) so the agent never deadlocks.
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
                // The agent ended the turn, so it is no longer waiting on any question.
                guard.pending_permissions.clear();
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
                        .send(Ok(TurnItem::Event(AgentEvent::TurnCompleted {
                            stop_reason,
                        })))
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

/// Hands a `session/request_permission` request to whoever consumes the active turn, or
/// declines it at once when nobody can be asked: no turn is running, the request is unusable,
/// or too many are already waiting.
async fn handle_permission_request(
    rpc_id: &Value,
    params: Option<&Value>,
    state: &Arc<Mutex<ReaderState>>,
    stdin: &Arc<Mutex<Option<ChildStdin>>>,
) {
    let queued = {
        let mut guard = state.lock().await;
        let turn_tx = guard.active_turn.as_ref().map(|turn| turn.tx.clone());
        let has_room = guard.pending_permissions.len() < MAX_PENDING_PERMISSIONS;
        let usable_id = rpc_id.is_u64() || rpc_id.is_i64() || rpc_id.is_string();
        match (turn_tx, params) {
            (Some(tx), Some(params)) if has_room && usable_id => {
                guard.next_permission = guard.next_permission.saturating_add(1);
                let request_id = format!("perm-{}", guard.next_permission);
                parse_permission_request(params, request_id).map(|request| {
                    guard.pending_permissions.insert(
                        request.request_id.clone(),
                        PendingPermission {
                            rpc_id: rpc_id.clone(),
                            option_ids: request
                                .options
                                .iter()
                                .map(|option| option.option_id.clone())
                                .collect(),
                        },
                    );
                    (tx, request)
                })
            }
            _ => None,
        }
    };

    let Some((tx, request)) = queued else {
        let _ = write_permission_result(stdin, rpc_id, &PermissionDecision::Cancelled).await;
        return;
    };
    let request_id = request.request_id.clone();
    if tx.send(Ok(TurnItem::Permission(request))).await.is_err() {
        // The turn's consumer is gone, so nobody will ever answer.
        let _ = answer_permission(state, stdin, &request_id, &PermissionDecision::Cancelled).await;
    }
}

async fn take_all_waiters(
    state: &Arc<Mutex<ReaderState>>,
) -> (
    Option<mpsc::Sender<Result<TurnItem, AcpError>>>,
    Vec<oneshot::Sender<Result<Value, AcpError>>>,
) {
    let mut guard = state.lock().await;
    guard.pending_permissions.clear();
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
