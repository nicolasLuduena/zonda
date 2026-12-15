use std::fs;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use zonda_acp::{
    AcpError, AgentHost, HostFuture, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_DELIVERABLE, MCP_TOOL_INSPECT_PROJECT, MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_RELOAD_PLUGINS, MCP_TOOL_RUN_MEDIA_TOOL, TurnSnapshotContext,
    zonda_mcp_tool_descriptors,
};
use zonda_doc::{
    ASSETS_DIR_NAME, MAX_COPY_DOC_BYTES, ParseLimits, read_bounded_file, read_copy_doc,
    read_copy_docs, resolve_project_asset_path, resolve_smart_media_path, sha256_bytes,
    sha256_file, validate_copy_doc_path, validate_identifier, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_proto::{DocumentDiff, Transaction};

use crate::error::DaemonError;
use crate::protocol::{PluginsResponse, WsServerMessage};
use crate::security::RequestAuth;
use crate::server::{ApiError, AppState, read_bounded_body_json};
use crate::time::now_rfc3339;

/// Loopback HTTP path serving Zonda's token-gated Streamable HTTP MCP server.
pub const MCP_ENDPOINT_PATH: &str = "/v1/mcp";

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const TRANSCRIPTS_SUBDIR: &str = "transcripts";
const MAX_TRANSCRIPT_FILES: usize = 64;
const TRANSCRIPT_EXTENSIONS: [&str; 5] = ["json", "srt", "vtt", "txt", "md"];

/// Concrete [`AgentHost`] implementation owned by L5 `zondad` (ADR-0001 §3), preventing any
/// `zondad <-> zonda-acp` dependency cycle while backing Zonda's token-gated MCP server.
#[derive(Clone)]
pub struct DaemonAgentHost {
    state: AppState,
}

impl std::fmt::Debug for DaemonAgentHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonAgentHost").finish_non_exhaustive()
    }
}

impl DaemonAgentHost {
    pub(crate) fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl AgentHost for DaemonAgentHost {
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let copy_doc_paths: Vec<String> = session.engine.copy_docs().keys().cloned().collect();
            let payload = json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "revision": session.engine.revision(),
                "can_undo": session.engine.can_undo(),
                "can_redo": session.engine.can_redo(),
                "copy_docs": copy_doc_paths,
                "project": session.engine.project(),
            });
            Ok(payload)
        })
    }

    fn inspect_deliverable<'a>(
        &'a self,
        project_dir: &'a Path,
        deliverable_id: &'a str,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            validate_identifier(deliverable_id, "deliverable_id")
                .map_err(|err| AcpError::HostRejected {
                    reason: err.to_string(),
                })?;
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let project = session.engine.project();
            let Some(deliverable) = project.deliverables.get(deliverable_id) else {
                return Err(AcpError::HostNotFound {
                    reason: format!("deliverable `{deliverable_id}` not found"),
                });
            };
            let composition = project.compositions.get(&deliverable.composition_id);
            let copy_doc_paths: Vec<String> = session.engine.copy_docs().keys().cloned().collect();

            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "revision": session.engine.revision(),
                "deliverable": deliverable,
                "composition": composition,
                "copy_docs": copy_doc_paths,
            }))
        })
    }

    fn inspect_copy_docs<'a>(
        &'a self,
        project_dir: &'a Path,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            drop(session);

            let docs_json = match path {
                Some(raw_rel) => {
                    let normalized =
                        validate_copy_doc_path(raw_rel).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    let content = read_copy_doc(&canonical_dir, &normalized).map_err(|err| {
                        match &err {
                            zonda_doc::DocError::Io { source, .. }
                                if source.kind() == std::io::ErrorKind::NotFound =>
                            {
                                AcpError::HostNotFound {
                                    reason: format!("Copy Doc `{normalized}` not found"),
                                }
                            }
                            _ => AcpError::HostRejected {
                                reason: err.to_string(),
                            },
                        }
                    })?;
                    vec![copy_doc_json(&normalized, &content)]
                }
                None => {
                    let docs =
                        read_copy_docs(&canonical_dir).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    docs.into_iter()
                        .map(|(rel, content)| copy_doc_json(&rel, &content))
                        .collect()
                }
            };

            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "docs": docs_json,
            }))
        })
    }

    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        media_id: Option<&'a str>,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            if let Some(mid) = media_id {
                validate_identifier(mid, "media_id").map_err(|err| AcpError::HostRejected {
                    reason: err.to_string(),
                })?;
            }
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            drop(session);

            let transcripts = load_transcripts(&canonical_dir, media_id, path)?;
            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "transcripts": transcripts,
            }))
        })
    }

    fn dispatch_transaction<'a>(
        &'a self,
        project_dir: &'a Path,
        transaction: Transaction,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, DocumentDiff> {
        Box::pin(async move {
            transaction
                .validate()
                .map_err(|err| AcpError::HostRejected {
                    reason: err.to_string(),
                })?;

            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;

            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let pre_label = match &turn_context {
                Some(ctx) => {
                    self.state
                        .chats
                        .pre_turn_snapshot_label_if_needed(&canonical_dir, ctx)
                        .await
                }
                None => None,
            };

            let (diff, pre_snap) = session
                .engine
                .commit_with_pre_snapshot(transaction, now_rfc3339(), pre_label.as_deref())
                .map_err(|err| map_daemon_error(DaemonError::Engine(err)))?;
            session.refresh_hashes().map_err(map_daemon_error)?;

            if let Some(ctx) = &turn_context {
                self.state
                    .chats
                    .record_turn_mutation(
                        &canonical_dir,
                        ctx,
                        pre_snap.map(|meta| meta.snapshot_id),
                    )
                    .await;
            }

            let project_dir_str = canonical_dir.to_string_lossy().into_owned();
            let _ = self.state.ws_tx.send(WsServerMessage::Diff {
                project_dir: project_dir_str,
                base_revision: diff.base_revision,
                revision: diff.revision,
                diff: diff.clone(),
            });
            drop(session);

            Ok(diff)
        })
    }

    fn run_media_tool<'a>(
        &'a self,
        project_dir: &'a Path,
        tool_name: &'a str,
        args: Value,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            let media_map = session.engine.project().media.clone();
            drop(session);

            match tool_name {
                "list_media" => {
                    let mut items = Vec::with_capacity(media_map.len());
                    for media in media_map.values() {
                        let exists = resolve_smart_media_path(&canonical_dir, media)
                            .is_ok_and(|p| p.is_file());
                        items.push(json!({
                            "id": media.id,
                            "kind": media.kind,
                            "storage": media.storage,
                            "asset_path": media.asset_path,
                            "size_bytes": media.size_bytes,
                            "width": media.width,
                            "height": media.height,
                            "sha256": media.sha256,
                            "exists": exists,
                        }));
                    }
                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "list_media",
                        "media": items,
                    }))
                }
                "verify_media" => {
                    let filter_id = args.get("media_id").and_then(Value::as_str);
                    if let Some(mid) = filter_id {
                        validate_identifier(mid, "args.media_id").map_err(|err| {
                            AcpError::HostRejected {
                                reason: err.to_string(),
                            }
                        })?;
                    }
                    let mut results = Vec::new();
                    let mut all_verified = true;

                    let targets: Vec<&zonda_doc::SmartMedia> = match filter_id {
                        Some(mid) => {
                            let Some(item) = media_map.get(mid) else {
                                return Err(AcpError::HostNotFound {
                                    reason: format!("Smart Media `{mid}` not found"),
                                });
                            };
                            vec![item]
                        }
                        None => media_map.values().collect(),
                    };

                    for media in targets {
                        match resolve_smart_media_path(&canonical_dir, media) {
                            Ok(resolved_path) => {
                                let actual_sha = sha256_file(&resolved_path).map_err(|err| {
                                    AcpError::HostRejected {
                                        reason: err.to_string(),
                                    }
                                })?;
                                let matched = actual_sha == media.sha256;
                                if !matched {
                                    all_verified = false;
                                }
                                results.push(json!({
                                    "media_id": media.id,
                                    "exists": true,
                                    "checksum_match": matched,
                                    "expected_sha256": media.sha256,
                                    "actual_sha256": actual_sha,
                                }));
                            }
                            Err(err) => {
                                all_verified = false;
                                results.push(json!({
                                    "media_id": media.id,
                                    "exists": false,
                                    "checksum_match": false,
                                    "error": err.to_string(),
                                }));
                            }
                        }
                    }

                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "verify_media",
                        "verified": all_verified,
                        "results": results,
                    }))
                }
                "probe_media" => {
                    let Some(mid) = args.get("media_id").and_then(Value::as_str) else {
                        return Err(AcpError::HostRejected {
                            reason: "probe_media requires string `args.media_id`".to_string(),
                        });
                    };
                    validate_identifier(mid, "args.media_id").map_err(|err| {
                        AcpError::HostRejected {
                            reason: err.to_string(),
                        }
                    })?;
                    let Some(media) = media_map.get(mid) else {
                        return Err(AcpError::HostNotFound {
                            reason: format!("Smart Media `{mid}` not found"),
                        });
                    };
                    let resolved = resolve_smart_media_path(&canonical_dir, media).map_err(|err| {
                        AcpError::HostRejected {
                            reason: err.to_string(),
                        }
                    })?;
                    let actual_bytes = fs::metadata(&resolved)
                        .map(|m| m.len())
                        .map_err(|source| AcpError::Io {
                            path: resolved.clone(),
                            source,
                        })?;
                    let actual_sha =
                        sha256_file(&resolved).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "probe_media",
                        "media": media,
                        "disk_bytes": actual_bytes,
                        "checksum_match": actual_sha == media.sha256,
                    }))
                }
                other => Err(AcpError::HostRejected {
                    reason: format!(
                        "unsupported media tool `{other}` (expected list_media, verify_media, or probe_media)"
                    ),
                }),
            }
        })
    }

    fn reload_plugins<'a>(&'a self, project_dir: Option<&'a Path>) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let cfg_dir = self
                .state
                .resolve_effective_config_dir(None)
                .map_err(map_daemon_error)?;
            let raw_project = project_dir.map(|p| p.to_string_lossy().into_owned());
            let canonical_project = AppState::normalize_optional_project_dir(raw_project.as_deref())
                .map_err(map_daemon_error)?;
            let registry = self
                .state
                .reload_plugins(&cfg_dir, canonical_project.as_deref())
                .await
                .map_err(map_daemon_error)?;
            let response = PluginsResponse::from(&registry);
            serde_json::to_value(response).map_err(|source| AcpError::MalformedJson { source })
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default, rename = "_meta")]
    _meta: Option<Value>,
}

/// Axum handler for `POST /v1/mcp` implementing Streamable HTTP JSON-RPC 2.0 MCP backed by
/// [`DaemonAgentHost`] (`&dyn AgentHost`) under ADR-0002 security controls.
pub(crate) async fn handle_mcp(
    State(state): State<AppState>,
    Extension(auth): Extension<RequestAuth>,
    body: Body,
) -> Result<Response, ApiError> {
    let req: McpRpcRequest = read_bounded_body_json(body).await?;
    if req.jsonrpc != "2.0" {
        return Ok(mcp_jsonrpc_error(
            req.id,
            -32600,
            "invalid jsonrpc version; expected \"2.0\"".to_string(),
        ));
    }

    // Notifications carry no `id` and expect no JSON-RPC response body.
    if req.id.is_none() {
        if req.method == "notifications/initialized" || req.method.starts_with("notifications/") {
            return Ok(StatusCode::ACCEPTED.into_response());
        }
        return Ok(mcp_jsonrpc_error(
            None,
            -32600,
            format!("method `{}` requires a JSON-RPC id", req.method),
        ));
    }

    let id = req.id.unwrap_or(Value::Null);
    match req.method.as_str() {
        "initialize" => Ok(mcp_jsonrpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {
                        "listChanged": false
                    }
                },
                "serverInfo": {
                    "name": "zonda-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "ping" => Ok(mcp_jsonrpc_ok(id, json!({}))),
        "tools/list" => {
            let tools = zonda_mcp_tool_descriptors();
            Ok(mcp_jsonrpc_ok(id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let call: McpToolCallParams = match serde_json::from_value(req.params) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return Ok(mcp_jsonrpc_error(
                        Some(id),
                        -32602,
                        format!("invalid tools/call params: {err}"),
                    ));
                }
            };
            let host = DaemonAgentHost::new(state.clone());
            let result = dispatch_mcp_tool_call(&state, &host, &auth, &call.name, call.arguments)
                .await;
            match result {
                Ok(tool_payload) => Ok(mcp_jsonrpc_ok(id, mcp_tool_ok(tool_payload))),
                Err(McpCallFailure::UnknownTool(name)) => Ok(mcp_jsonrpc_error(
                    Some(id),
                    -32602,
                    format!("unknown MCP tool `{name}`"),
                )),
                Err(McpCallFailure::ToolError(msg)) => Ok(mcp_jsonrpc_ok(id, mcp_tool_err(msg))),
            }
        }
        other => Ok(mcp_jsonrpc_error(
            Some(id),
            -32601,
            format!("unknown MCP method `{other}`"),
        )),
    }
}

enum McpCallFailure {
    UnknownTool(String),
    ToolError(String),
}

fn reject_unknown_arg_keys(
    args_obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), McpCallFailure> {
    for key in args_obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(McpCallFailure::ToolError(format!(
                "unexpected argument `{key}`"
            )));
        }
    }
    Ok(())
}

fn optional_str_arg<'a>(
    args_obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, McpCallFailure> {
    match args_obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn required_str_arg<'a>(
    args_obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, McpCallFailure> {
    match args_obj.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be a string"
        ))),
        None => Err(McpCallFailure::ToolError(format!(
            "missing required string argument `{key}`"
        ))),
    }
}

async fn dispatch_mcp_tool_call(
    state: &AppState,
    host: &dyn AgentHost,
    auth: &RequestAuth,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, McpCallFailure> {
    let args_obj = match arguments {
        Value::Null => serde_json::Map::new(),
        Value::Object(map) => map,
        _ => {
            return Err(McpCallFailure::ToolError(
                "MCP tool arguments must be a JSON object".to_string(),
            ));
        }
    };

    let raw_project_dir = optional_str_arg(&args_obj, "project_dir")?;

    match tool_name {
        MCP_TOOL_INSPECT_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            host.inspect_project(&project_dir)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_DELIVERABLE => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "deliverable_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?;
            host.inspect_deliverable(&project_dir, deliverable_id)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_COPY_DOCS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "path"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let path = optional_str_arg(&args_obj, "path")?;
            host.inspect_copy_docs(&project_dir, path)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_TRANSCRIPT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "media_id", "path"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_id = optional_str_arg(&args_obj, "media_id")?;
            let path = optional_str_arg(&args_obj, "path")?;
            host.inspect_transcript(&project_dir, media_id, path)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_DISPATCH_TRANSACTION => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "transaction"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let Some(tx_val) = args_obj.get("transaction").cloned() else {
                return Err(McpCallFailure::ToolError(
                    "dispatch_transaction requires object `transaction`".to_string(),
                ));
            };
            let tx: Transaction = serde_json::from_value(tx_val)
                .map_err(|err| McpCallFailure::ToolError(format!("invalid transaction: {err}")))?;

            let turn_ctx = match auth {
                RequestAuth::McpSession {
                    project_dir: scoped_dir,
                    thread_id,
                } => state.chats.active_turn_context(scoped_dir, thread_id).await,
                RequestAuth::Daemon => None,
            };

            let diff = host
                .dispatch_transaction(&project_dir, tx, turn_ctx)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            serde_json::to_value(diff)
                .map_err(|e| McpCallFailure::ToolError(format!("failed to serialize diff: {e}")))
        }
        MCP_TOOL_RUN_MEDIA_TOOL => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "tool_name", "args"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_tool_name = required_str_arg(&args_obj, "tool_name")?;
            let tool_args = match args_obj.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(_) => {
                    return Err(McpCallFailure::ToolError(
                        "argument `args` must be a JSON object".to_string(),
                    ));
                }
            };
            host.run_media_tool(&project_dir, media_tool_name, tool_args)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_RELOAD_PLUGINS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = match (auth, raw_project_dir) {
                (RequestAuth::McpSession { .. }, _) => {
                    Some(resolve_authorized_project_dir(auth, raw_project_dir)?)
                }
                (RequestAuth::Daemon, Some(raw)) => {
                    Some(resolve_authorized_project_dir(auth, Some(raw))?)
                }
                (RequestAuth::Daemon, None) => None,
            };
            host.reload_plugins(project_dir.as_deref())
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        other => Err(McpCallFailure::UnknownTool(other.to_string())),
    }
}

fn resolve_authorized_project_dir(
    auth: &RequestAuth,
    raw_project_dir: Option<&str>,
) -> Result<PathBuf, McpCallFailure> {
    match auth {
        RequestAuth::Daemon => {
            let Some(raw) = raw_project_dir else {
                return Err(McpCallFailure::ToolError(
                    "missing required `project_dir` argument".to_string(),
                ));
            };
            let path = PathBuf::from(raw);
            validate_no_traversal(&path)
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            Ok(path)
        }
        RequestAuth::McpSession {
            project_dir: scoped_dir,
            thread_id: _,
        } => {
            if let Some(raw) = raw_project_dir {
                let candidate = PathBuf::from(raw);
                validate_no_traversal(&candidate)
                    .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
                let canonical = fs::canonicalize(&candidate).map_err(|err| {
                    McpCallFailure::ToolError(format!(
                        "invalid project_dir `{}`: {err}",
                        candidate.display()
                    ))
                })?;
                if canonical != *scoped_dir {
                    return Err(McpCallFailure::ToolError(
                        "MCP session token is scoped strictly to its bound Project directory"
                            .to_string(),
                    ));
                }
            }
            Ok(scoped_dir.clone())
        }
    }
}

fn copy_doc_json(rel_path: &str, content: &str) -> Value {
    json!({
        "path": rel_path,
        "content": content,
        "bytes": content.len(),
        "sha256": sha256_bytes(content.as_bytes()),
    })
}

fn load_transcripts(
    canonical_project: &Path,
    media_id: Option<&str>,
    path: Option<&str>,
) -> Result<Vec<Value>, AcpError> {
    let limits = ParseLimits {
        max_bytes: MAX_COPY_DOC_BYTES,
        max_depth: 32,
    };

    if let Some(rel_path) = path {
        let resolved = resolve_project_asset_path(canonical_project, rel_path).map_err(|err| {
            match &err {
                zonda_doc::DocError::Io { source, .. }
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    AcpError::HostNotFound {
                        reason: format!("transcript `{rel_path}` not found"),
                    }
                }
                _ => AcpError::HostRejected {
                    reason: err.to_string(),
                },
            }
        })?;
        let sym_meta = fs::symlink_metadata(&resolved).map_err(|source| AcpError::Io {
            path: resolved.clone(),
            source,
        })?;
        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
            return Err(AcpError::PathTraversal { path: resolved });
        }
        let bytes = read_bounded_file(&resolved, limits).map_err(|err| AcpError::HostRejected {
            reason: err.to_string(),
        })?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        return Ok(vec![json!({
            "path": rel_path,
            "media_id": media_id,
            "content": text,
            "bytes": bytes.len(),
            "sha256": sha256_bytes(&bytes),
        })]);
    }

    let Some(canonical_assets) =
        verify_existing_child_within_root(canonical_project, ASSETS_DIR_NAME).map_err(|err| {
            AcpError::HostRejected {
                reason: err.to_string(),
            }
        })?
    else {
        return Ok(Vec::new());
    };
    if !canonical_assets.is_dir() {
        return Ok(Vec::new());
    }

    let Some(canonical_transcripts) =
        verify_existing_child_within_root(&canonical_assets, TRANSCRIPTS_SUBDIR).map_err(|err| {
            AcpError::HostRejected {
                reason: err.to_string(),
            }
        })?
    else {
        return Ok(Vec::new());
    };
    let transcripts_sym = fs::symlink_metadata(canonical_assets.join(TRANSCRIPTS_SUBDIR))
        .map_err(|source| AcpError::Io {
            path: canonical_assets.join(TRANSCRIPTS_SUBDIR),
            source,
        })?;
    if transcripts_sym.file_type().is_symlink() || !canonical_transcripts.is_dir() {
        return Err(AcpError::PathTraversal {
            path: canonical_assets.join(TRANSCRIPTS_SUBDIR),
        });
    }

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    let read_dir = fs::read_dir(&canonical_transcripts).map_err(|source| AcpError::Io {
        path: canonical_transcripts.clone(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| AcpError::Io {
            path: canonical_transcripts.clone(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            return Err(AcpError::PathTraversal { path: entry.path() });
        };
        if name_str.starts_with('.') {
            continue;
        }
        entries.push((name_str.to_string(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut results = Vec::new();
    for (file_name, entry_path) in entries {
        let sym_meta = fs::symlink_metadata(&entry_path).map_err(|source| AcpError::Io {
            path: entry_path.clone(),
            source,
        })?;
        if sym_meta.file_type().is_symlink() {
            return Err(AcpError::PathTraversal { path: entry_path });
        }
        if !sym_meta.is_file() {
            continue;
        }
        let canonical_file = fs::canonicalize(&entry_path).map_err(|source| AcpError::Io {
            path: entry_path.clone(),
            source,
        })?;
        if !canonical_file.starts_with(&canonical_transcripts) {
            return Err(AcpError::PathTraversal { path: entry_path });
        }

        let ext = canonical_file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if !TRANSCRIPT_EXTENSIONS.contains(&ext) {
            continue;
        }
        let stem = canonical_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if let Some(target_id) = media_id
            && stem != target_id
        {
            continue;
        }
        if results.len() >= MAX_TRANSCRIPT_FILES {
            break;
        }

        let bytes =
            read_bounded_file(&canonical_file, limits).map_err(|err| AcpError::HostRejected {
                reason: err.to_string(),
            })?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        results.push(json!({
            "path": format!("{ASSETS_DIR_NAME}/{TRANSCRIPTS_SUBDIR}/{file_name}"),
            "media_id": stem,
            "content": text,
            "bytes": bytes.len(),
            "sha256": sha256_bytes(&bytes),
        }));
    }

    Ok(results)
}

fn map_daemon_error(err: DaemonError) -> AcpError {
    match err {
        DaemonError::Acp(acp_err) => acp_err,
        DaemonError::Doc(zonda_doc::DocError::PathTraversal { path }) => {
            AcpError::PathTraversal { path }
        }
        DaemonError::Engine(zonda_engine::EngineError::NotFound { kind, id }) => {
            AcpError::HostNotFound {
                reason: format!("{kind} `{id}` not found"),
            }
        }
        other => AcpError::HostRejected {
            reason: other.to_string(),
        },
    }
}

fn mcp_jsonrpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
    )
        .into_response()
}

fn mcp_jsonrpc_error(id: Option<Value>, code: i64, message: String) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": {
                "code": code,
                "message": message
            }
        })),
    )
        .into_response()
}

fn mcp_tool_ok(structured: Value) -> Value {
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "structuredContent": structured,
        "isError": false
    })
}

fn mcp_tool_err(message: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}
