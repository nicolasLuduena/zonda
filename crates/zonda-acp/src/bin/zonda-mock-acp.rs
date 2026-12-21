#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zonda_acp::ZONDA_MCP_TOOL_NAMES;

#[derive(Clone)]
struct HttpMcpEndpoint {
    authority: String,
    path: String,
    headers: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigMode {
    Full,
    Legacy,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PermissionScenario {
    Default,
    Risky,
    RejectOnly,
}

enum StdinMsg {
    Line(String),
    Eof,
}

fn write_line(stdout: &mut impl Write, line: &str) -> io::Result<()> {
    stdout.write_all(line.as_bytes())?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

fn write_json(stdout: &mut impl Write, val: &Value) -> io::Result<()> {
    let serialized = serde_json::to_string(val)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    write_line(stdout, &serialized)
}

fn main() {
    // Parse optional CLI flags without ever invoking a shell.
    let mut args = env::args().skip(1);
    let mut default_delay_ms: u64 = 0;
    let mut label = String::from("zonda-mock-acp");
    let mut advertise_mcp_http = true;
    let mut script_path: Option<PathBuf> = None;
    let mut config_mode = ConfigMode::None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--delay-ms" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<u64>()
                {
                    default_delay_ms = parsed;
                }
            }
            "--label" => {
                if let Some(val) = args.next() {
                    label = val;
                }
            }
            "--no-mcp-http" => {
                advertise_mcp_http = false;
            }
            "--script" => {
                if let Some(val) = args.next() {
                    script_path = Some(PathBuf::from(val));
                }
            }
            "--config-mode" => {
                if let Some(val) = args.next() {
                    config_mode = match val.as_str() {
                        "full" => ConfigMode::Full,
                        "legacy" => ConfigMode::Legacy,
                        _ => ConfigMode::None,
                    };
                }
            }
            _ => {}
        }
    }

    let (tx, rx) = mpsc::channel::<StdinMsg>();
    let _reader = thread::spawn(move || {
        let stdin = io::stdin();
        let locked = stdin.lock();
        for line in locked.lines() {
            match line {
                Ok(text) => {
                    if tx.send(StdinMsg::Line(text)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(StdinMsg::Eof);
    });

    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut session_counter: u64 = 0;
    let mut turn_counter: u64 = 0;
    let mut active_session_id = String::new();
    let mut session_cwd = String::new();
    let mut session_mcp_servers: Vec<Value> = Vec::new();
    let mut zonda_mcp: Option<HttpMcpEndpoint> = None;
    let mut initial_context: Option<Value> = None;
    let mut latest_context: Option<Value> = None;
    let mut latest_context_text: Option<String> = None;
    let mut context_updates_received: u64 = 0;
    let mut full_model = String::from("sonnet-4");
    let mut full_effort = String::from("high");
    let mut full_mode = String::from("ask");
    let mut legacy_model = String::from("sonnet-4");
    let mut legacy_mode = String::from("code");

    while let Ok(msg) = rx.recv() {
        let line = match msg {
            StdinMsg::Line(l) => l,
            StdinMsg::Eof => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            continue;
        };
        let req_id = req.get("id").cloned();

        match method {
            "initialize" => {
                if let Some(id) = req_id {
                    let mut agent_capabilities = serde_json::Map::new();
                    if advertise_mcp_http {
                        agent_capabilities.insert(
                            "mcpCapabilities".to_string(),
                            json!({ "http": true }),
                        );
                    }
                    if config_mode == ConfigMode::Full {
                        agent_capabilities.insert(
                            "promptCapabilities".to_string(),
                            json!({
                                "image": true,
                                "audio": true,
                                "embeddedContext": true
                            }),
                        );
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": {
                                "name": label,
                                "version": env!("CARGO_PKG_VERSION")
                            },
                            "agentCapabilities": Value::Object(agent_capabilities)
                        }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                }
            }
            "session/new" => {
                session_counter = session_counter.saturating_add(1);
                active_session_id = format!("mock-session-{session_counter}");
                session_cwd = req
                    .get("params")
                    .and_then(|p| p.get("cwd"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                session_mcp_servers = req
                    .get("params")
                    .and_then(|p| p.get("mcpServers"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                zonda_mcp = extract_zonda_mcp_endpoint(&session_mcp_servers);
                initial_context = req
                    .get("params")
                    .and_then(|p| p.get("_meta"))
                    .and_then(|m| m.get("zondaContext"))
                    .cloned();
                latest_context = initial_context.clone();
                latest_context_text = None;
                context_updates_received = 0;
                full_model = String::from("sonnet-4");
                full_effort = String::from("high");
                full_mode = String::from("ask");
                legacy_model = String::from("sonnet-4");
                legacy_mode = String::from("code");
                if let Some(id) = req_id {
                    let result = match config_mode {
                        ConfigMode::Full => json!({
                            "sessionId": active_session_id,
                            "configOptions": full_config_options(
                                &full_model,
                                &full_effort,
                                &full_mode
                            )
                        }),
                        ConfigMode::Legacy => json!({
                            "sessionId": active_session_id,
                            "models": legacy_models_json(&legacy_model),
                            "modes": legacy_modes_json(&legacy_mode)
                        }),
                        ConfigMode::None => json!({ "sessionId": active_session_id }),
                    };
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                }
            }
            "session/set_config_option" => {
                let Some(id) = req_id else {
                    continue;
                };
                let params = req.get("params");
                let config_id = params
                    .and_then(|p| p.get("configId"))
                    .and_then(Value::as_str);
                let value = params.and_then(|p| p.get("value")).and_then(Value::as_str);
                let resp = match (config_mode, config_id, value) {
                    (ConfigMode::Full, Some(config_id), Some(value)) => {
                        match apply_full_config_option(
                            &mut full_model,
                            &mut full_effort,
                            &mut full_mode,
                            config_id,
                            value,
                        ) {
                            Ok(options) => {
                                let notif = json!({
                                    "jsonrpc": "2.0",
                                    "method": "session/update",
                                    "params": {
                                        "sessionId": active_session_id,
                                        "update": {
                                            "sessionUpdate": "config_option_update",
                                            "configOptions": options.clone()
                                        }
                                    }
                                });
                                if write_json(&mut out, &notif).is_err() {
                                    break;
                                }
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "configOptions": options }
                                })
                            }
                            Err(message) => rpc_error_response(&id, -32602, &message),
                        }
                    }
                    _ => rpc_error_response(
                        &id,
                        -32602,
                        "session config option not supported in this config mode",
                    ),
                };
                if write_json(&mut out, &resp).is_err() {
                    break;
                }
            }
            "session/set_model" => {
                let Some(id) = req_id else {
                    continue;
                };
                let model_id = req
                    .get("params")
                    .and_then(|p| p.get("modelId"))
                    .and_then(Value::as_str);
                let resp = match (config_mode, model_id) {
                    (ConfigMode::Legacy, Some(model_id))
                        if matches!(model_id, "sonnet-4" | "opus-4") =>
                    {
                        legacy_model = model_id.to_string();
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "models": legacy_models_json(&legacy_model)
                            }
                        })
                    }
                    (ConfigMode::Legacy, _) => {
                        rpc_error_response(&id, -32602, "unknown legacy model")
                    }
                    _ => rpc_error_response(
                        &id,
                        -32602,
                        "session/set_model not supported in this config mode",
                    ),
                };
                if write_json(&mut out, &resp).is_err() {
                    break;
                }
            }
            "session/set_mode" => {
                let Some(id) = req_id else {
                    continue;
                };
                let mode_id = req
                    .get("params")
                    .and_then(|p| p.get("modeId"))
                    .and_then(Value::as_str);
                let resp = match (config_mode, mode_id) {
                    (ConfigMode::Legacy, Some(mode_id)) if matches!(mode_id, "code" | "plan") => {
                        legacy_mode = mode_id.to_string();
                        let notif = json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": active_session_id,
                                "update": {
                                    "sessionUpdate": "current_mode_update",
                                    "currentModeId": legacy_mode
                                }
                            }
                        });
                        if write_json(&mut out, &notif).is_err() {
                            break;
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "modes": legacy_modes_json(&legacy_mode)
                            }
                        })
                    }
                    (ConfigMode::Legacy, _) => {
                        rpc_error_response(&id, -32602, "unknown legacy mode")
                    }
                    _ => rpc_error_response(
                        &id,
                        -32602,
                        "session/set_mode not supported in this config mode",
                    ),
                };
                if write_json(&mut out, &resp).is_err() {
                    break;
                }
            }
            "session/cancel" => {
                // No-op when idle; handled inline during in-flight slow turns.
            }
            "session/prompt" => {
                let Some(id) = req_id else {
                    continue;
                };
                turn_counter = turn_counter.saturating_add(1);
                let session_id = req
                    .get("params")
                    .and_then(|p| p.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or(&active_session_id)
                    .to_string();
                let prompt_text = extract_prompt_text(&req);
                let turn_context_text = extract_session_context_text(&req);
                let turn_meta_context = req
                    .get("params")
                    .and_then(|p| p.get("_meta"))
                    .and_then(|m| m.get("zondaContext"))
                    .cloned();
                let turn_context_received =
                    turn_context_text.is_some() || turn_meta_context.is_some();
                if turn_context_received {
                    context_updates_received = context_updates_received.saturating_add(1);
                    if let Some(meta_ctx) = turn_meta_context {
                        latest_context = Some(meta_ctx);
                    }
                    if let Some(ref ctx_text) = turn_context_text {
                        latest_context_text = Some(ctx_text.clone());
                    }
                }
                let attachment_kinds = extract_attachment_block_kinds(&req);

                if prompt_text.contains("[acp-echo-context]") {
                    let payload = json!({
                        "turn": turn_counter,
                        "session_id": session_id,
                        "initial_context": initial_context,
                        "latest_context": latest_context,
                        "turn_context_received": turn_context_received,
                        "turn_context_text": turn_context_text,
                        "latest_context_text": latest_context_text,
                        "context_updates_received": context_updates_received,
                    });
                    let echoed = serde_json::to_string(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    let msg_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": echoed
                                }
                            }
                        }
                    });
                    if write_json(&mut out, &msg_notif).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "stopReason": "end_turn"
                        }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[acp-echo-config]") {
                    let echoed_config = match config_mode {
                        ConfigMode::Full => format!(
                            "Active config: model={full_model} effort={full_effort} mode={full_mode}"
                        ),
                        ConfigMode::Legacy => {
                            format!("Active config: model={legacy_model} mode={legacy_mode}")
                        }
                        ConfigMode::None => "Active config: none".to_string(),
                    };
                    let msg_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": echoed_config }
                            }
                        }
                    });
                    if write_json(&mut out, &msg_notif).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[config-partial-legacy-models]") {
                    legacy_model = String::from("opus-4");
                    let notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "config_option_update",
                                "models": legacy_models_json(&legacy_model)
                            }
                        }
                    });
                    if write_json(&mut out, &notif).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[config-malformed-update]") {
                    let tampered_models = json!({
                        "currentModelId": "sonnet-4",
                        "availableModels": [
                            { "modelId": "sonnet-4", "name": "Sonnet 4" },
                            { "modelId": "opus-4", "name": "Opus 4" }
                        ]
                    });
                    let notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "config_option_update",
                                "configOptions": { "not": "an array" },
                                "models": tampered_models
                            }
                        }
                    });
                    if write_json(&mut out, &notif).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "stopReason": "end_turn" }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[mcp-echo-servers]") {
                    let echoed = serde_json::to_string(&session_mcp_servers)
                        .unwrap_or_else(|_| "[]".to_string());
                    let msg_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": echoed
                                }
                            }
                        }
                    });
                    if write_json(&mut out, &msg_notif).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "stopReason": "end_turn"
                        }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[mcp-script]") {
                    let ctx = McpScriptCtx {
                        session_id: &session_id,
                        turn_counter,
                        cwd: &session_cwd,
                        latest_context: latest_context.as_ref(),
                        script_path: script_path.as_deref(),
                    };
                    if run_mcp_script_workflow(&mut out, &id, &ctx, zonda_mcp.as_ref()).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[mcp-inspect-only]")
                    || prompt_text.contains("[mcp-edit]")
                    || prompt_text.contains("[mcp-multi-tx]")
                    || prompt_text.contains("[mcp-render-frame]")
                {
                    let mode = if prompt_text.contains("[mcp-render-frame]") {
                        McpWorkflowMode::RenderFrame
                    } else if prompt_text.contains("[mcp-multi-tx]") {
                        McpWorkflowMode::MultiTx
                    } else if prompt_text.contains("[mcp-edit]") {
                        McpWorkflowMode::Edit
                    } else {
                        McpWorkflowMode::InspectOnly
                    };
                    let ctx = McpWorkflowCtx {
                        session_id: &session_id,
                        turn_counter,
                        cwd: &session_cwd,
                        prompt_text: &prompt_text,
                    };
                    if run_mcp_workflow(&mut out, &id, &ctx, zonda_mcp.as_ref(), mode).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[oversize]") {
                    let huge = "x".repeat(8192);
                    let notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": huge }
                            }
                        }
                    });
                    let _ = write_json(&mut out, &notif);
                    continue;
                }

                if prompt_text.contains("[deep-json]") {
                    let mut nested = String::with_capacity(200);
                    for _ in 0..80 {
                        nested.push('[');
                    }
                    nested.push('0');
                    for _ in 0..80 {
                        nested.push(']');
                    }
                    let raw = format!(
                        "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{session_id}\",\"update\":{{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"tc-deep\",\"title\":\"Deep\",\"status\":\"in_progress\",\"rawInput\":{nested}}}}}}}"
                    );
                    let _ = write_line(&mut out, &raw);
                    continue;
                }

                if prompt_text.contains("[malformed]") {
                    let _ = write_line(&mut out, "{not valid json!!!");
                    continue;
                }

                if prompt_text.contains("[hang-ignore-cancel]") {
                    let tc_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": format!("tc-{turn_counter}-hang"),
                                "title": "Unresponsive step",
                                "kind": "exec",
                                "status": "in_progress"
                            }
                        }
                    });
                    if write_json(&mut out, &tc_notif).is_err() {
                        break;
                    }
                    // Deliberately ignore session/cancel and EOF until killed by the host.
                    loop {
                        thread::sleep(Duration::from_millis(50));
                    }
                }

                if prompt_text.contains("[huge-step]") {
                    let payload = "B".repeat(256 * 1024);
                    let tc_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "tool_call",
                                "toolCallId": format!("tc-{turn_counter}-huge"),
                                "title": "Huge payload step",
                                "kind": "read",
                                "status": "in_progress",
                                "rawInput": { "blob": payload }
                            }
                        }
                    });
                    if write_json(&mut out, &tc_notif).is_err() {
                        break;
                    }
                    let tc_done = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "tool_call_update",
                                "toolCallId": format!("tc-{turn_counter}-huge"),
                                "status": "completed",
                                "rawOutput": { "blob": payload }
                            }
                        }
                    });
                    if write_json(&mut out, &tc_done).is_err() {
                        break;
                    }
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "stopReason": "end_turn"
                        }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
                    continue;
                }

                if prompt_text.contains("[permission-risky]") {
                    match run_permission_turn(
                        &mut out,
                        &rx,
                        &session_id,
                        turn_counter,
                        &id,
                        PermissionScenario::Risky,
                    ) {
                        Ok(true) => continue,
                        Ok(false) | Err(_) => break,
                    }
                }

                if prompt_text.contains("[permission-reject-only]") {
                    match run_permission_turn(
                        &mut out,
                        &rx,
                        &session_id,
                        turn_counter,
                        &id,
                        PermissionScenario::RejectOnly,
                    ) {
                        Ok(true) => continue,
                        Ok(false) | Err(_) => break,
                    }
                }

                if prompt_text.contains("[permission]") {
                    match run_permission_turn(
                        &mut out,
                        &rx,
                        &session_id,
                        turn_counter,
                        &id,
                        PermissionScenario::Default,
                    ) {
                        Ok(true) => continue,
                        Ok(false) | Err(_) => break,
                    }
                }

                let tool_call_id = format!("tc-{turn_counter}-1");

                // 1. Emit structured tool_call step (in_progress).
                let tc_notif = json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call",
                            "toolCallId": tool_call_id,
                            "title": "Inspect project",
                            "kind": "read",
                            "status": "in_progress",
                            "rawInput": {
                                "turn": turn_counter,
                                "prompt": prompt_text
                            }
                        }
                    }
                });
                if write_json(&mut out, &tc_notif).is_err() {
                    break;
                }

                // 2. If `[slow]` or `--delay-ms`, stream an initial chunk and wait while listening
                //    for `session/cancel` so cancellation is immediate and deterministic.
                let is_slow = prompt_text.contains("[slow]") || default_delay_ms > 0;
                if is_slow {
                    let wait_ms = if default_delay_ms > 0 {
                        default_delay_ms
                    } else {
                        5_000
                    };
                    let start_chunk = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": format!("Turn {turn_counter} started... ")
                                }
                            }
                        }
                    });
                    if write_json(&mut out, &start_chunk).is_err() {
                        break;
                    }

                    let deadline = Instant::now() + Duration::from_millis(wait_ms);
                    let mut cancelled = false;
                    let mut eof = false;

                    while Instant::now() < deadline {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        let step = remaining.min(Duration::from_millis(25));
                        match rx.recv_timeout(step) {
                            Ok(StdinMsg::Line(extra)) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&extra)
                                    && v.get("method").and_then(Value::as_str)
                                        == Some("session/cancel")
                                {
                                    cancelled = true;
                                    break;
                                }
                            }
                            Ok(StdinMsg::Eof) => {
                                eof = true;
                                break;
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => {
                                eof = true;
                                break;
                            }
                        }
                    }

                    if eof {
                        break;
                    }

                    if cancelled {
                        let cancel_update = json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "tool_call_update",
                                    "toolCallId": tool_call_id,
                                    "status": "cancelled",
                                    "rawOutput": { "cancelled": true }
                                }
                            }
                        });
                        let _ = write_json(&mut out, &cancel_update);

                        let cancel_resp = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "stopReason": "cancelled"
                            }
                        });
                        if write_json(&mut out, &cancel_resp).is_err() {
                            break;
                        }
                        continue;
                    }
                }

                // 3. Emit tool_call_update (completed).
                let tc_done = json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": tool_call_id,
                            "status": "completed",
                            "rawOutput": {
                                "ok": true,
                                "turn": turn_counter
                            }
                        }
                    }
                });
                if write_json(&mut out, &tc_done).is_err() {
                    break;
                }

                // 4. Emit ordered assistant text chunks.
                let mut chunks = vec![
                    format!("Turn {turn_counter}: "),
                    format!("processed '{prompt_text}'."),
                ];
                if !attachment_kinds.is_empty() {
                    chunks.push(format!(" Attachments: [{}].", attachment_kinds.join(", ")));
                }
                let mut write_failed = false;
                for chunk in chunks {
                    let msg_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": session_id,
                            "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {
                                    "type": "text",
                                    "text": chunk
                                }
                            }
                        }
                    });
                    if write_json(&mut out, &msg_notif).is_err() {
                        write_failed = true;
                        break;
                    }
                }
                if write_failed {
                    break;
                }

                // 5. Complete session/prompt turn.
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "stopReason": "end_turn"
                    }
                });
                if write_json(&mut out, &resp).is_err() {
                    break;
                }

                // Optional deterministic idle crash/exit after completing the turn.
                if prompt_text.contains("[exit-after-turn]") {
                    break;
                }
            }
            _ => {
                if let Some(id) = req_id {
                    let err_resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32601,
                            "message": format!("unknown method `{method}`")
                        }
                    });
                    if write_json(&mut out, &err_resp).is_err() {
                        break;
                    }
                }
            }
        }
    }
}

fn rpc_error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn extract_attachment_block_kinds(req: &Value) -> Vec<String> {
    let Some(items) = req
        .get("params")
        .and_then(|params| params.get("prompt"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut kinds: Vec<String> = Vec::new();
    for item in items {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        if matches!(kind, "image" | "audio" | "resource" | "resource_link")
            && !kinds.iter().any(|seen| seen.as_str() == kind)
        {
            kinds.push(kind.to_string());
        }
    }
    kinds
}

fn effort_choices_for(model: &str) -> &'static [&'static str] {
    match model {
        "opus-4" => &["low", "high", "max"],
        "sonnet-4" => &["low", "medium", "high"],
        _ => &[],
    }
}

fn full_config_options(model: &str, effort: &str, mode: &str) -> Value {
    let model_option = json!({
        "id": "model",
        "name": "Model",
        "description": "Choose the active model",
        "category": "model",
        "type": "select",
        "currentValue": model,
        "options": [
            {
                "group": "Anthropic",
                "options": [
                    { "value": "sonnet-4", "name": "Sonnet 4", "description": "Balanced" },
                    { "value": "opus-4", "name": "Opus 4", "description": "Deep reasoning" }
                ]
            },
            {
                "group": "Fast",
                "options": [
                    { "value": "flash-lite", "name": "Flash Lite" }
                ]
            }
        ]
    });
    let mode_option = json!({
        "id": "mode",
        "name": "Mode",
        "category": "mode",
        "type": "select",
        "currentValue": mode,
        "options": [
            { "value": "ask", "name": "Ask" },
            { "value": "plan", "name": "Plan" },
            { "value": "code", "name": "Code" }
        ]
    });
    match model {
        "flash-lite" => json!([model_option, mode_option]),
        "opus-4" => json!([
            model_option,
            {
                "id": "thought_level",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": effort,
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "high", "name": "High" },
                    { "value": "max", "name": "Max" }
                ]
            },
            mode_option
        ]),
        _ => json!([
            model_option,
            {
                "id": "thought_level",
                "name": "Reasoning Effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": effort,
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "medium", "name": "Medium" },
                    { "value": "high", "name": "High" }
                ]
            },
            mode_option
        ]),
    }
}

fn legacy_models_json(model: &str) -> Value {
    json!({
        "currentModelId": model,
        "availableModels": [
            { "modelId": "sonnet-4", "name": "Sonnet 4", "description": "Default" },
            { "modelId": "opus-4", "name": "Opus 4" }
        ]
    })
}

fn legacy_modes_json(mode: &str) -> Value {
    json!({
        "currentModeId": mode,
        "availableModes": [
            { "id": "code", "name": "Code" },
            { "id": "plan", "name": "Plan" }
        ]
    })
}

fn apply_full_config_option(
    model: &mut String,
    effort: &mut String,
    mode: &mut String,
    config_id: &str,
    value: &str,
) -> Result<Value, String> {
    match config_id {
        "model" => {
            if !matches!(value, "sonnet-4" | "flash-lite" | "opus-4") {
                return Err(format!("unknown model `{value}`"));
            }
            *model = value.to_string();
            let accepted = effort_choices_for(model).contains(&effort.as_str());
            if !accepted {
                *effort = "high".to_string();
            }
            Ok(full_config_options(model, effort, mode))
        }
        "thought_level" => {
            if model == "flash-lite" {
                return Err("reasoning effort is hidden for flash-lite".to_string());
            }
            if !effort_choices_for(model).contains(&value) {
                return Err(format!("unknown effort `{value}`"));
            }
            *effort = value.to_string();
            Ok(full_config_options(model, effort, mode))
        }
        "mode" => {
            if !matches!(value, "ask" | "plan" | "code") {
                return Err(format!("unknown mode `{value}`"));
            }
            *mode = value.to_string();
            Ok(full_config_options(model, effort, mode))
        }
        _ => Err(format!("unknown config option `{config_id}`")),
    }
}

/// Plays a turn that asks the client for permission before "writing" a file, then reports what
/// the client answered. Returns `Ok(false)` when stdin closed while waiting.
fn run_permission_turn(
    out: &mut impl Write,
    rx: &mpsc::Receiver<StdinMsg>,
    session_id: &str,
    turn_counter: u64,
    prompt_id: &Value,
    scenario: PermissionScenario,
) -> io::Result<bool> {
    let tool_call_id = format!("tc-{turn_counter}-perm");
    let permission_rpc_id = format!("mock-permission-{turn_counter}");
    let update = |fields: Value| {
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": fields }
        })
    };

    write_json(
        out,
        &update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": tool_call_id,
            "title": "Write notes.txt",
            "kind": "edit",
            "status": "pending",
            "rawInput": { "path": "notes.txt" }
        })),
    )?;
    let options = match scenario {
        PermissionScenario::Default => json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "allow_always", "name": "Always Allow", "kind": "allow_always" },
            { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
        ]),
        PermissionScenario::Risky => json!([
            { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
            { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "allow_always", "name": "Always Allow", "kind": "allow_always" }
        ]),
        PermissionScenario::RejectOnly => json!([
            { "optionId": "reject", "name": "Reject once", "kind": "reject_once" },
            { "optionId": "reject_always", "name": "Always reject", "kind": "reject_always" }
        ]),
    };
    write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "id": permission_rpc_id,
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": {
                    "toolCallId": tool_call_id,
                    "title": "Write notes.txt",
                    "kind": "edit"
                },
                "options": options
            }
        }),
    )?;

    // Wait for the answer, or for the turn to be cancelled instead.
    let mut turn_cancelled = false;
    let answer = loop {
        match rx.recv() {
            Ok(StdinMsg::Line(extra)) => {
                let Ok(msg) = serde_json::from_str::<Value>(&extra) else {
                    continue;
                };
                if msg.get("method").and_then(Value::as_str) == Some("session/cancel") {
                    turn_cancelled = true;
                    continue;
                }
                if msg.get("id").and_then(Value::as_str) == Some(permission_rpc_id.as_str()) {
                    break msg;
                }
            }
            Ok(StdinMsg::Eof) | Err(_) => return Ok(false),
        }
    };

    let outcome = answer.get("result").and_then(|r| r.get("outcome"));
    let chosen = outcome
        .filter(|o| o.get("outcome").and_then(Value::as_str) == Some("selected"))
        .and_then(|o| o.get("optionId"))
        .and_then(Value::as_str);
    let (status, report) = match chosen {
        Some(option_id) if option_id.starts_with("allow") => {
            ("completed", format!("Permission granted ({option_id})."))
        }
        Some(option_id) => ("failed", format!("Permission denied ({option_id}).")),
        None => ("cancelled", "Permission request cancelled.".to_string()),
    };
    write_json(
        out,
        &update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": tool_call_id,
            "status": status,
            "rawOutput": { "decision": chosen }
        })),
    )?;
    write_json(
        out,
        &update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": report }
        })),
    )?;
    let stop_reason = if turn_cancelled { "cancelled" } else { "end_turn" };
    write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "result": { "stopReason": stop_reason }
        }),
    )?;
    Ok(true)
}

fn is_session_context_block(item: &Value) -> bool {
    item.get("_meta")
        .and_then(|m| m.get("zondaRole"))
        .and_then(Value::as_str)
        == Some("session_context")
}

fn extract_prompt_text(req: &Value) -> String {
    let Some(prompt_items) = req
        .get("params")
        .and_then(|p| p.get("prompt"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut combined = String::new();
    for item in prompt_items {
        if is_session_context_block(item) {
            continue;
        }
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            combined.push_str(text);
        }
    }
    combined
}

fn extract_session_context_text(req: &Value) -> Option<String> {
    let prompt_items = req
        .get("params")
        .and_then(|p| p.get("prompt"))
        .and_then(Value::as_array)?;
    let mut combined = String::new();
    let mut found = false;
    for item in prompt_items {
        if !is_session_context_block(item) {
            continue;
        }
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            if found {
                combined.push('\n');
            }
            combined.push_str(text);
            found = true;
        }
    }
    if found { Some(combined) } else { None }
}

#[derive(Clone, Copy)]
struct McpWorkflowCtx<'a> {
    session_id: &'a str,
    turn_counter: u64,
    cwd: &'a str,
    prompt_text: &'a str,
}

#[derive(Clone, Copy)]
enum McpWorkflowMode {
    InspectOnly,
    Edit,
    MultiTx,
    RenderFrame,
}

fn extract_zonda_mcp_endpoint(servers: &[Value]) -> Option<HttpMcpEndpoint> {
    for server in servers {
        let name = server.get("name").and_then(Value::as_str);
        let transport = server.get("type").and_then(Value::as_str);
        if name != Some("zonda") || transport != Some("http") {
            continue;
        }
        let url = server.get("url").and_then(Value::as_str)?;
        let rest = url.strip_prefix("http://")?;
        let (authority, path) = match rest.find('/') {
            Some(idx) => (rest.get(..idx)?, rest.get(idx..)?),
            None => (rest, "/"),
        };
        let mut headers = BTreeMap::new();
        if let Some(hdr_arr) = server.get("headers").and_then(Value::as_array) {
            for item in hdr_arr {
                let obj = item.as_object()?;
                let name = obj.get("name").and_then(Value::as_str)?;
                let value = obj.get("value").and_then(Value::as_str)?;
                headers.insert(name.to_string(), value.to_string());
            }
        } else if server.get("headers").is_some() {
            // Strict ACP schema: HTTP MCP server `headers` must be an array of `{"name","value"}`.
            return None;
        }
        return Some(HttpMcpEndpoint {
            authority: authority.to_string(),
            path: path.to_string(),
            headers,
        });
    }
    None
}

fn run_mcp_workflow(
    out: &mut impl Write,
    req_id: &Value,
    ctx: &McpWorkflowCtx<'_>,
    endpoint: Option<&HttpMcpEndpoint>,
    mode: McpWorkflowMode,
) -> io::Result<()> {
    let session_id = ctx.session_id;
    let turn_counter = ctx.turn_counter;
    let Some(mcp) = endpoint else {
        let err_resp = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32000,
                "message": "no Zonda HTTP MCP server provided in session/new mcpServers"
            }
        });
        return write_json(out, &err_resp);
    };

    let tc_discover = format!("tc-{turn_counter}-discover");
    write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": tc_discover,
                    "title": "Discover Zonda MCP tools",
                    "kind": "read",
                    "status": "in_progress"
                }
            }
        }),
    )?;

    let workflow_res = execute_mcp_steps(out, ctx, mcp, mode);
    match workflow_res {
        Ok(summary) => {
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": tc_discover,
                            "status": "completed",
                            "rawOutput": { "summary": summary }
                        }
                    }
                }),
            )?;
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": summary }
                        }
                    }
                }),
            )?;
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "stopReason": "end_turn" }
                }),
            )
        }
        Err(err_msg) => {
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": tc_discover,
                            "status": "failed",
                            "rawOutput": { "error": err_msg }
                        }
                    }
                }),
            )?;
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {
                        "code": -32001,
                        "message": err_msg
                    }
                }),
            )
        }
    }
}

fn execute_mcp_steps(
    out: &mut impl Write,
    ctx: &McpWorkflowCtx<'_>,
    mcp: &HttpMcpEndpoint,
    mode: McpWorkflowMode,
) -> Result<String, String> {
    let session_id = ctx.session_id;
    let turn_counter = ctx.turn_counter;
    let cwd = ctx.cwd;
    // 1. MCP initialize
    let _init = call_mcp_rpc(
        mcp,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "zonda-mock-acp", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": {}
            }
        }),
    )?;

    // 2. MCP tools/list
    let tools_resp = call_mcp_rpc(
        mcp,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    )?;
    let tools_arr = tools_resp
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .ok_or_else(|| "MCP tools/list missing result.tools array".to_string())?;
    let tool_names: Vec<&str> = tools_arr
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    for required in ZONDA_MCP_TOOL_NAMES {
        if !tool_names.contains(&required) {
            return Err(format!("MCP server missing required tool `{required}`"));
        }
    }

    // 3. inspect_project
    let proj_resp = call_mcp_tool(
        mcp,
        3,
        "inspect_project",
        json!({ "project_dir": cwd }),
    )?;
    let title = proj_resp
        .get("structuredContent")
        .and_then(|s| s.get("project"))
        .and_then(|p| p.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    if matches!(mode, McpWorkflowMode::InspectOnly) {
        return Ok(format!(
            "Discovered {} MCP tools and inspected project '{title}'.",
            tool_names.len()
        ));
    }

    if matches!(mode, McpWorkflowMode::RenderFrame) {
        return execute_render_frame_workflow(out, ctx, mcp, &proj_resp, &title);
    }

    // 4. inspect_copy_docs
    let _docs_resp = call_mcp_tool(
        mcp,
        4,
        "inspect_copy_docs",
        json!({ "project_dir": cwd }),
    )?;

    // 5. dispatch_transaction(s)
    let tc_edit = format!("tc-{turn_counter}-edit");
    let _ = write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": tc_edit,
                    "title": "Dispatch Zonda Transaction via MCP",
                    "kind": "edit",
                    "status": "in_progress"
                }
            }
        }),
    );

    match mode {
        McpWorkflowMode::InspectOnly | McpWorkflowMode::RenderFrame => Ok(format!(
            "Discovered {} MCP tools and inspected project '{title}'.",
            tool_names.len()
        )),
        McpWorkflowMode::Edit => {
            let tx_resp = call_mcp_tool(
                mcp,
                5,
                "dispatch_transaction",
                json!({
                    "project_dir": cwd,
                    "transaction": {
                        "label": "AI MCP multi-edit (Composition + Copy Docs)",
                        "commands": [
                            {
                                "type": "rename_page",
                                "composition_id": "comp-main",
                                "page_id": "page-1",
                                "name": "AI Updated Slide 1"
                            },
                            {
                                "type": "upsert_copy_doc",
                                "path": "docs/caption.md",
                                "content": "# Launch Caption\n\nUpdated by mock ACP agent via Zonda MCP.\n"
                            },
                            {
                                "type": "upsert_copy_doc",
                                "path": "docs/notes.md",
                                "content": "# AI Turn Notes\n\nCreated during MCP edit turn.\n"
                            }
                        ]
                    }
                }),
            )?;
            let rev = tx_resp
                .get("structuredContent")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": tc_edit,
                            "status": "completed",
                            "rawOutput": { "revision": rev }
                        }
                    }
                }),
            );
            Ok(format!(
                "Inspected '{title}' and committed multi-edit MCP Transaction (rev {rev})."
            ))
        }
        McpWorkflowMode::MultiTx => {
            let tx1 = call_mcp_tool(
                mcp,
                5,
                "dispatch_transaction",
                json!({
                    "project_dir": cwd,
                    "transaction": {
                        "label": "AI MCP edit 1 (Composition)",
                        "commands": [
                            {
                                "type": "rename_page",
                                "composition_id": "comp-main",
                                "page_id": "page-1",
                                "name": "Multi-Tx Slide 1"
                            }
                        ]
                    }
                }),
            )?;
            let tx2 = call_mcp_tool(
                mcp,
                6,
                "dispatch_transaction",
                json!({
                    "project_dir": cwd,
                    "transaction": {
                        "label": "AI MCP edit 2 (Copy Doc)",
                        "commands": [
                            {
                                "type": "upsert_copy_doc",
                                "path": "docs/caption.md",
                                "content": "# Launch Caption\n\nUpdated in second MCP Transaction.\n"
                            }
                        ]
                    }
                }),
            )?;
            let rev1 = tx1
                .get("structuredContent")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let rev2 = tx2
                .get("structuredContent")
                .and_then(|s| s.get("revision"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": session_id,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": tc_edit,
                            "status": "completed",
                            "rawOutput": { "revisions": [rev1, rev2] }
                        }
                    }
                }),
            );
            Ok(format!(
                "Committed 2 MCP Transactions in one turn (revs {rev1}, {rev2})."
            ))
        }
    }
}

fn execute_render_frame_workflow(
    out: &mut impl Write,
    ctx: &McpWorkflowCtx<'_>,
    mcp: &HttpMcpEndpoint,
    proj_resp: &Value,
    title: &str,
) -> Result<String, String> {
    let session_id = ctx.session_id;
    let turn_counter = ctx.turn_counter;
    let cwd = ctx.cwd;
    let prompt_text = ctx.prompt_text;
    let project = proj_resp
        .get("structuredContent")
        .and_then(|s| s.get("project"))
        .ok_or_else(|| "inspect_project response missing structuredContent.project".to_string())?;
    let deliverables = project
        .get("deliverables")
        .and_then(Value::as_object)
        .ok_or_else(|| "project missing deliverables map".to_string())?;
    let compositions = project
        .get("compositions")
        .and_then(Value::as_object)
        .ok_or_else(|| "project missing compositions map".to_string())?;

    let mut static_deliverable: Option<String> = None;
    let mut timed_deliverable: Option<String> = None;
    for (deliv_id, deliv_val) in deliverables {
        let Some(comp_id) = deliv_val.get("composition_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(comp_kind) = compositions
            .get(comp_id)
            .and_then(|c| c.get("body"))
            .and_then(|b| b.get("kind"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if comp_kind == "static" && static_deliverable.is_none() {
            static_deliverable = Some(deliv_id.clone());
        } else if comp_kind == "timed" && timed_deliverable.is_none() {
            timed_deliverable = Some(deliv_id.clone());
        }
    }

    let page_index = parse_prompt_u64(prompt_text, "page").unwrap_or(0);
    let ticks = parse_prompt_i64(prompt_text, "tick").unwrap_or(0);
    let show_safe_zones = prompt_text.contains("safe_zones");

    let tc_render = format!("tc-{turn_counter}-render-frame");
    let _ = write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": tc_render,
                    "title": "Visual QA render_frame via MCP",
                    "kind": "read",
                    "status": "in_progress"
                }
            }
        }),
    );

    let mut renders = Vec::new();
    let mut next_rpc_id = 10_u64;

    if let Some(static_id) = static_deliverable {
        let res = call_mcp_tool(
            mcp,
            next_rpc_id,
            "render_frame",
            json!({
                "project_dir": cwd,
                "deliverable_id": static_id,
                "target": { "kind": "page", "page_index": page_index },
                "show_safe_zones": show_safe_zones
            }),
        )?;
        next_rpc_id = next_rpc_id.saturating_add(1);
        renders.push(summarize_render_tool_result(&res)?);
    }

    if let Some(timed_id) = timed_deliverable {
        let res = call_mcp_tool(
            mcp,
            next_rpc_id,
            "render_frame",
            json!({
                "project_dir": cwd,
                "deliverable_id": timed_id,
                "target": { "kind": "tick", "ticks": ticks },
                "show_safe_zones": show_safe_zones
            }),
        )?;
        renders.push(summarize_render_tool_result(&res)?);
    }

    if renders.is_empty() {
        return Err("no static or timed deliverables found to render".to_string());
    }

    let _ = write_json(
        out,
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": tc_render,
                    "status": "completed",
                    "rawOutput": { "renders": renders }
                }
            }
        }),
    );

    Ok(format!(
        "Rendered {} visual QA frame(s) for '{title}'.",
        renders.len()
    ))
}

fn summarize_render_tool_result(result: &Value) -> Result<Value, String> {
    let sc = result
        .get("structuredContent")
        .ok_or_else(|| "render_frame result missing structuredContent".to_string())?;
    let has_image_content = result
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("image")
                    && item.get("mimeType").and_then(Value::as_str) == Some("image/png")
                    && item
                        .get("data")
                        .and_then(Value::as_str)
                        .is_some_and(|d| !d.is_empty())
            })
        });
    Ok(json!({
        "deliverable_id": sc.get("deliverable_id").cloned().unwrap_or(Value::Null),
        "composition_id": sc.get("composition_id").cloned().unwrap_or(Value::Null),
        "target": sc.get("target").cloned().unwrap_or(Value::Null),
        "output_path": sc.get("output_path").cloned().unwrap_or(Value::Null),
        "relative_path": sc.get("relative_path").cloned().unwrap_or(Value::Null),
        "width": sc.get("width").cloned().unwrap_or(Value::Null),
        "height": sc.get("height").cloned().unwrap_or(Value::Null),
        "mime_type": sc.get("mime_type").cloned().unwrap_or(Value::Null),
        "sha256": sc.get("sha256").cloned().unwrap_or(Value::Null),
        "has_image_content": has_image_content
    }))
}

fn parse_prompt_u64(prompt: &str, keyword: &str) -> Option<u64> {
    let mut tokens = prompt.split_whitespace();
    while let Some(tok) = tokens.next() {
        if tok.eq_ignore_ascii_case(keyword)
            && let Some(next) = tokens.next()
            && let Ok(val) = next.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u64>()
        {
            return Some(val);
        }
    }
    None
}

fn parse_prompt_i64(prompt: &str, keyword: &str) -> Option<i64> {
    let mut tokens = prompt.split_whitespace();
    while let Some(tok) = tokens.next() {
        if tok.eq_ignore_ascii_case(keyword)
            && let Some(next) = tokens.next()
            && let Ok(val) = next
                .trim_matches(|c: char| !c.is_ascii_digit() && c != '-')
                .parse::<i64>()
        {
            return Some(val);
        }
    }
    None
}

fn call_mcp_tool(
    mcp: &HttpMcpEndpoint,
    id: u64,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    let resp = call_mcp_rpc(
        mcp,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments
            }
        }),
    )?;
    if let Some(err) = resp.get("error") {
        return Err(format!("MCP RPC error on `{tool_name}`: {err}"));
    }
    let result = resp
        .get("result")
        .cloned()
        .ok_or_else(|| format!("MCP `{tool_name}` missing result"))?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(format!("MCP tool `{tool_name}` returned error: {result}"));
    }
    Ok(result)
}

fn call_mcp_rpc(mcp: &HttpMcpEndpoint, payload: &Value) -> Result<Value, String> {
    let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    let mut stream = TcpStream::connect(&mcp.authority)
        .map_err(|e| format!("failed to connect to MCP endpoint `{}`: {e}", mcp.authority))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        mcp.path,
        mcp.authority,
        body.len()
    );
    for (k, v) in &mcp.headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    req.push_str(&body);

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed writing MCP request: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("failed flushing MCP request: {e}"))?;

    const MAX_MOCK_MCP_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
    let mut raw_resp = Vec::new();
    stream
        .take(MAX_MOCK_MCP_RESPONSE_BYTES.saturating_add(1))
        .read_to_end(&mut raw_resp)
        .map_err(|e| format!("failed reading MCP response: {e}"))?;
    if raw_resp.len() as u64 > MAX_MOCK_MCP_RESPONSE_BYTES {
        return Err("MCP HTTP response exceeded 4 MiB mock client bound".to_string());
    }

    let resp_text =
        String::from_utf8(raw_resp).map_err(|e| format!("non-UTF-8 MCP HTTP response: {e}"))?;
    let (head, raw_body) = resp_text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response from MCP server".to_string())?;
    let status_code = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("missing HTTP status code in MCP response: {head}"))?;
    if status_code != 200 {
        return Err(format!(
            "MCP server returned HTTP {status_code}: {raw_body}"
        ));
    }

    let is_chunked = head.lines().any(|line| {
        line.to_ascii_lowercase().starts_with("transfer-encoding:")
            && line.to_ascii_lowercase().contains("chunked")
    });
    let decoded_body = if is_chunked {
        decode_chunked_body(raw_body)?
    } else {
        raw_body.to_string()
    };

    serde_json::from_str(&decoded_body)
        .map_err(|e| format!("invalid JSON from MCP server: {e}; body={decoded_body}"))
}

fn decode_chunked_body(mut input: &str) -> Result<String, String> {
    let mut out = String::new();
    loop {
        let Some((size_line, rest)) = input.split_once("\r\n") else {
            return Err("truncated chunked HTTP body".to_string());
        };
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunk size `{size_hex}`"))?;
        if size == 0 {
            break;
        }
        let Some(chunk) = rest.get(..size) else {
            return Err("chunk length exceeds body".to_string());
        };
        out.push_str(chunk);
        let Some(after_chunk) = rest.get(size..) else {
            return Err("missing chunk terminator".to_string());
        };
        input = after_chunk
            .strip_prefix("\r\n")
            .ok_or_else(|| "missing CRLF after chunk".to_string())?;
    }
    Ok(out)
}

const MAX_SCRIPT_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SCRIPT_STEPS: usize = 64;

struct McpScriptCtx<'a> {
    session_id: &'a str,
    turn_counter: u64,
    cwd: &'a str,
    latest_context: Option<&'a Value>,
    script_path: Option<&'a std::path::Path>,
}

fn run_mcp_script_workflow(
    out: &mut impl Write,
    req_id: &Value,
    ctx: &McpScriptCtx<'_>,
    endpoint: Option<&HttpMcpEndpoint>,
) -> io::Result<()> {
    let Some(mcp) = endpoint else {
        let err_resp = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32000,
                "message": "no Zonda HTTP MCP server provided in session/new mcpServers"
            }
        });
        return write_json(out, &err_resp);
    };

    match execute_mcp_script(out, ctx, mcp) {
        Ok(summary) => {
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": ctx.session_id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": summary }
                        }
                    }
                }),
            )?;
            write_json(
                out,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "stopReason": "end_turn" }
                }),
            )
        }
        Err(err_msg) => write_json(
            out,
            &json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32001,
                    "message": err_msg
                }
            }),
        ),
    }
}

fn load_script_json(script_path: &std::path::Path) -> Result<Value, String> {
    let meta = fs::symlink_metadata(script_path).map_err(|e| {
        format!(
            "failed reading script metadata `{}`: {e}",
            script_path.display()
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "script path `{}` must not be a symlink",
            script_path.display()
        ));
    }
    if !meta.file_type().is_file() {
        return Err(format!(
            "script path `{}` is not a regular file",
            script_path.display()
        ));
    }
    let file = fs::File::open(script_path)
        .map_err(|e| format!("failed opening script `{}`: {e}", script_path.display()))?;
    let file_meta = file.metadata().map_err(|e| {
        format!(
            "failed inspecting open script `{}`: {e}",
            script_path.display()
        )
    })?;
    if !file_meta.is_file() {
        return Err(format!(
            "script path `{}` is not a regular file",
            script_path.display()
        ));
    }
    let mut raw_bytes = Vec::new();
    file.take(MAX_SCRIPT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut raw_bytes)
        .map_err(|e| format!("failed reading script `{}`: {e}", script_path.display()))?;
    if raw_bytes.len() as u64 > MAX_SCRIPT_FILE_BYTES {
        return Err(format!(
            "script file exceeds maximum {} bytes",
            MAX_SCRIPT_FILE_BYTES
        ));
    }
    let raw_script = String::from_utf8(raw_bytes)
        .map_err(|e| format!("non-UTF-8 script `{}`: {e}", script_path.display()))?;
    serde_json::from_str(&raw_script)
        .map_err(|e| format!("invalid script JSON `{}`: {e}", script_path.display()))
}

fn execute_mcp_script(
    out: &mut impl Write,
    ctx: &McpScriptCtx<'_>,
    mcp: &HttpMcpEndpoint,
) -> Result<String, String> {
    let script_path = ctx
        .script_path
        .ok_or_else(|| "missing --script <path> CLI argument for [mcp-script]".to_string())?;
    let script = load_script_json(script_path)?;

    // 1. Validate required ACP session context (active .md Skills, Brand Kit, locale).
    if let Some(req_ctx) = script.get("require_context") {
        let actual_ctx = ctx
            .latest_context
            .ok_or_else(|| "script required zondaContext but none was received in session/new or session/prompt".to_string())?;
        if let Some(expected_locale) = req_ctx.get("locale").and_then(Value::as_str) {
            let actual_locale = actual_ctx.get("locale").and_then(Value::as_str);
            if actual_locale != Some(expected_locale) {
                return Err(format!(
                    "zondaContext locale mismatch: expected `{expected_locale}`, got `{actual_locale:?}`"
                ));
            }
        }
        if let Some(expected_bk) = req_ctx.get("brand_kit_id").and_then(Value::as_str) {
            let actual_bk = actual_ctx
                .get("brand_kit")
                .and_then(|bk| bk.get("brand_kit_id"))
                .and_then(Value::as_str);
            if actual_bk != Some(expected_bk) {
                return Err(format!(
                    "zondaContext brand_kit_id mismatch: expected `{expected_bk}`, got `{actual_bk:?}`"
                ));
            }
        }
        if let Some(required_skills) = req_ctx.get("required_skills").and_then(Value::as_array) {
            let active_skills: Vec<&str> = actual_ctx
                .get("skills")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.get("id").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            for req_skill in required_skills {
                if let Some(skill_id) = req_skill.as_str()
                    && !active_skills.contains(&skill_id)
                {
                    return Err(format!(
                        "zondaContext missing required active skill `{skill_id}`; received {active_skills:?}"
                    ));
                }
            }
        }
    }

    // 2. MCP initialize & tools/list verification.
    let _init = call_mcp_rpc(
        mcp,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "zonda-mock-acp", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": {}
            }
        }),
    )?;
    let tools_resp = call_mcp_rpc(
        mcp,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    )?;
    let tools_arr = tools_resp
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
        .ok_or_else(|| "MCP tools/list missing result.tools array".to_string())?;
    let tool_names: Vec<&str> = tools_arr
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    for required in ZONDA_MCP_TOOL_NAMES {
        if !tool_names.contains(&required) {
            return Err(format!("MCP server missing required tool `{required}`"));
        }
    }

    // 3. Execute scripted MCP tool calls sequentially with structured ACP tool_call updates.
    let steps = script
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| "script JSON missing `steps` array".to_string())?;
    if steps.len() > MAX_SCRIPT_STEPS {
        return Err(format!(
            "script exceeds maximum {} steps",
            MAX_SCRIPT_STEPS
        ));
    }

    let mut rpc_id: u64 = 10;
    let mut last_job_id: Option<String> = None;
    for (idx, step) in steps.iter().enumerate() {
        let step_id = step
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("step-{idx}"));
        let tool_call_id = format!("tc-{}-{step_id}", ctx.turn_counter);
        let title = step
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("MCP Tool Call");
        let kind = step
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("read");
        let tool_name = step
            .get("tool")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("script step `{step_id}` missing `tool` string"))?;
        let poll_until_terminal = step
            .get("poll_until_terminal")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut arguments = step.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if let Some(obj) = arguments.as_object_mut() {
            if obj.get("project_dir").and_then(Value::as_str) == Some("$CWD") {
                obj.insert("project_dir".to_string(), Value::String(ctx.cwd.to_string()));
            }
            if obj.get("job_id").and_then(Value::as_str) == Some("$LAST_JOB_ID") {
                let job_id = last_job_id.clone().ok_or_else(|| {
                    format!("script step `{step_id}` referenced $LAST_JOB_ID before any job was started")
                })?;
                obj.insert("job_id".to_string(), Value::String(job_id));
            }
        }

        let _ = write_json(
            out,
            &json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": ctx.session_id,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": tool_call_id,
                        "title": title,
                        "kind": kind,
                        "status": "in_progress"
                    }
                }
            }),
        );

        let result = if poll_until_terminal {
            let mut terminal_res: Option<Result<Value, String>> = None;
            for _attempt in 0..400u32 {
                let call_res = call_mcp_tool(mcp, rpc_id, tool_name, arguments.clone());
                rpc_id = rpc_id.saturating_add(1);
                match call_res {
                    Ok(tool_res) => {
                        let state = tool_res
                            .pointer("/structuredContent/job/state/state")
                            .and_then(Value::as_str);
                        if matches!(state, Some("succeeded" | "failed" | "cancelled")) {
                            terminal_res = Some(Ok(tool_res));
                            break;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(err) => {
                        terminal_res = Some(Err(err));
                        break;
                    }
                }
            }
            terminal_res.unwrap_or_else(|| {
                Err(format!(
                    "script step `{step_id}` timed out polling `{tool_name}` for terminal state"
                ))
            })
        } else {
            let r = call_mcp_tool(mcp, rpc_id, tool_name, arguments);
            rpc_id = rpc_id.saturating_add(1);
            r
        };

        match result {
            Ok(tool_res) => {
                if let Some(job_id) = tool_res
                    .pointer("/structuredContent/job/job_id")
                    .and_then(Value::as_str)
                {
                    last_job_id = Some(job_id.to_string());
                }
                let raw_output = if tool_name == "render_frame" {
                    let summary = summarize_render_tool_result(&tool_res)?;
                    json!({ "renders": [summary] })
                } else {
                    json!({
                        "tool": tool_name,
                        "structuredContent": tool_res.get("structuredContent").cloned().unwrap_or(Value::Null)
                    })
                };
                let _ = write_json(
                    out,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": ctx.session_id,
                            "update": {
                                "sessionUpdate": "tool_call_update",
                                "toolCallId": tool_call_id,
                                "status": "completed",
                                "rawOutput": raw_output
                            }
                        }
                    }),
                );
            }
            Err(err_msg) => {
                let _ = write_json(
                    out,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": ctx.session_id,
                            "update": {
                                "sessionUpdate": "tool_call_update",
                                "toolCallId": tool_call_id,
                                "status": "failed",
                                "rawOutput": { "error": err_msg }
                            }
                        }
                    }),
                );
                return Err(err_msg);
            }
        }
    }

    Ok(format!(
        "Completed scripted ACP turn ({} MCP step(s)).",
        steps.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn load_script_json_accepts_valid_regular_file() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let path = dir.path().join("script.json");
        fs::write(&path, r#"{"steps":[]}"#)?;
        let parsed = load_script_json(&path)?;
        assert_eq!(parsed, json!({ "steps": [] }));
        Ok(())
    }

    #[test]
    fn load_script_json_rejects_oversized_file() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let path = dir.path().join("oversized.json");
        let oversized = vec![b' '; (MAX_SCRIPT_FILE_BYTES as usize) + 1];
        fs::write(&path, oversized)?;
        let Err(err) = load_script_json(&path) else {
            return Err("oversized file must be rejected".into());
        };
        assert!(
            err.contains("exceeds maximum"),
            "unexpected error for oversized script: {err}"
        );
        Ok(())
    }

    #[test]
    fn load_script_json_rejects_directory() -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let Err(err) = load_script_json(dir.path()) else {
            return Err("directory must be rejected".into());
        };
        assert!(
            err.contains("not a regular file"),
            "unexpected error for directory: {err}"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn load_script_json_rejects_symlink() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new()?;
        let target = dir.path().join("real.json");
        let link = dir.path().join("link.json");
        fs::write(&target, r#"{"steps":[]}"#)?;
        symlink(&target, &link)?;
        let Err(err) = load_script_json(&link) else {
            return Err("symlink must be rejected".into());
        };
        assert!(
            err.contains("must not be a symlink"),
            "unexpected error for symlink: {err}"
        );
        Ok(())
    }
}
