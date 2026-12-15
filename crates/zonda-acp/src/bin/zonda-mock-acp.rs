#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::env;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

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
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": {
                                "name": label,
                                "version": env!("CARGO_PKG_VERSION")
                            },
                            "agentCapabilities": {}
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
                if let Some(id) = req_id {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": active_session_id
                        }
                    });
                    if write_json(&mut out, &resp).is_err() {
                        break;
                    }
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
                let chunks = [
                    format!("Turn {turn_counter}: "),
                    format!("processed '{prompt_text}'."),
                ];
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
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            combined.push_str(text);
        }
    }
    combined
}
