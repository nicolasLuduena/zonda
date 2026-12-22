//! Ticket #171: the daemon persists where each tool-call step fell in the assistant's text
//! (`ToolCallRecord::text_offset`, UTF-8 bytes of `assistant_text` before the step), and that
//! position stays right when secret redaction changes the length of the text.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, CHATS_DIR_NAME, ChatTurn, ExternalMcpServer, McpTransport,
    REDACTED_VALUE, ToolCallStatus, TurnStatus,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, RunningDaemon,
    WsServerMessage, start_daemon,
};

fn say(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

fn think(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } })
}

fn call(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Step {id}"),
        "kind": "execute", "status": "in_progress", "rawInput": { "command": id }
    })
}

fn update(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
        "rawOutput": { "ok": true }
    })
}

/// Writes a small ACP stdio agent that answers every prompt with exactly `updates`, in order.
fn write_scripted_agent(dir: &Path, updates: &[Value]) -> PathBuf {
    let lines: String = updates
        .iter()
        .map(|u| {
            let frame = json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": { "sessionId": "sess-171", "update": u }
            });
            format!("{frame}\n")
        })
        .collect();
    let updates_path = dir.join("updates.ndjson");
    fs::write(&updates_path, lines).expect("write agent updates");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-171"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      cat 'UPDATES'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#
    .replace("UPDATES", &updates_path.to_string_lossy());
    let agent = dir.join("scripted-agent.sh");
    fs::write(&agent, script).expect("write agent");
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("chmod agent");
    agent
}

struct Studio {
    _tmp: TempDir,
    daemon: RunningDaemon,
    client: DaemonClient,
    project_dir: PathBuf,
    scratch: PathBuf,
}

impl Studio {
    async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let daemon = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: tmp.path().join("rt"),
            config_dir: Some(tmp.path().join("cfg")),
            projects_dir: Some(tmp.path().join("projects")),
        })
        .await
        .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        let project = client
            .new_project("Order", Some(&tmp.path().join("order")), None, None)
            .await
            .expect("create project");
        let scratch = tmp.path().join("scratch");
        fs::create_dir_all(&scratch).expect("scratch dir");
        Self {
            project_dir: PathBuf::from(project.project_dir),
            scratch,
            daemon,
            client,
            _tmp: tmp,
        }
    }

    /// Registers an enabled external MCP server whose configuration holds `secrets`, so the
    /// daemon must keep them out of everything it persists.
    async fn register_secrets(&self, secrets: &[&str]) {
        let headers: BTreeMap<String, String> = secrets
            .iter()
            .enumerate()
            .map(|(idx, secret)| (format!("X-Secret-{idx}"), (*secret).to_string()))
            .collect();
        self.client
            .upsert_external_mcp_server(
                ExternalMcpServer {
                    name: "remote-assets".to_string(),
                    enabled: true,
                    transport: McpTransport::Http {
                        url: "https://mcp.assets.example/v1".to_string(),
                        headers,
                    },
                    allow_insecure_loopback: false,
                },
                None,
            )
            .await
            .expect("register external MCP server");
    }

    fn chat_file(&self, thread_id: &str) -> PathBuf {
        self.project_dir
            .join(".zonda")
            .join(CHATS_DIR_NAME)
            .join(format!("{thread_id}.json"))
    }

    /// Runs one prompt against an agent that streams `updates`, and returns the finished turn as
    /// a client that reloads the thread reads it, after checking it matches the file on disk.
    async fn run_turn(&self, thread_id: &str, start: bool, updates: &[Value]) -> ChatTurn {
        let agent = write_scripted_agent(&self.scratch, updates);
        let program = Some(agent.to_string_lossy().into_owned());
        let project_dir = self.project_dir.to_string_lossy().into_owned();
        let mut ws = self
            .client
            .connect_ws(Some(&self.project_dir))
            .await
            .expect("connect ws");
        let _ = ws.next_message().await;
        if start {
            self.client
                .start_chat_thread(&ChatStartRequest {
                    project_dir: project_dir.clone(),
                    profile: AgentProfileKind::Mock,
                    thread_id: Some(thread_id.to_string()),
                    title: None,
                    program: program.clone(),
                    args: None,
                })
                .await
                .expect("start thread");
        }
        let ack = self
            .client
            .send_chat_prompt(&ChatPromptRequest {
                project_dir,
                thread_id: thread_id.to_string(),
                prompt: "Go".to_string(),
                attachments: Vec::new(),
                profile: None,
                program,
                args: None,
                workspace_context: None,
            })
            .await
            .expect("send prompt");
        loop {
            let message = tokio::time::timeout(Duration::from_secs(20), ws.next_message())
                .await
                .expect("turn timed out")
                .expect("ws open")
                .expect("ws decode");
            if let WsServerMessage::AgentEvent { turn_id, event, .. } = message
                && turn_id == ack.turn_id
            {
                match event {
                    AgentEvent::TurnCompleted { .. } => break,
                    AgentEvent::TurnFailed { error } => panic!("scripted turn failed: {error}"),
                    _ => {}
                }
            }
        }
        ws.close().await.expect("close ws");

        let reloaded = self
            .client
            .get_chat_thread(&self.project_dir, thread_id)
            .await
            .expect("reload thread")
            .thread;
        let on_disk: Value = serde_json::from_str(
            &fs::read_to_string(self.chat_file(thread_id)).expect("read chat file"),
        )
        .expect("parse chat file");
        assert_eq!(
            serde_json::to_value(&reloaded).expect("thread to json"),
            on_disk,
            "a reload must see exactly what was persisted"
        );
        let turn = reloaded
            .turns
            .into_iter()
            .find(|t| t.turn_id == ack.turn_id)
            .expect("finished turn persisted");
        assert_eq!(
            turn.status,
            TurnStatus::Completed,
            "error: {:?}",
            turn.error
        );
        turn
    }

    async fn stop(self) {
        self.daemon.shutdown().await.expect("shutdown daemon");
    }
}

/// Splits a persisted turn at its step positions: the text before the first step, between each
/// pair of steps, and after the last one. Panics when an offset is not a position in the text.
fn text_around_steps(turn: &ChatTurn) -> Vec<&str> {
    let text = turn.assistant_text.as_str();
    let mut segments = Vec::with_capacity(turn.steps.len() + 1);
    let mut from = 0usize;
    for step in &turn.steps {
        let offset = step.text_offset.unwrap_or_else(|| {
            panic!(
                "step `{}` was persisted without its position",
                step.tool_call_id
            )
        });
        let at = usize::try_from(offset).expect("offset fits usize");
        segments.push(text.get(from..at).unwrap_or_else(|| {
            panic!(
                "step `{}` offset {at} is not a position after {from} in {text:?}",
                step.tool_call_id
            )
        }));
        from = at;
    }
    segments.push(&text[from..]);
    segments
}

fn step_ids(turn: &ChatTurn) -> Vec<&str> {
    turn.steps.iter().map(|s| s.tool_call_id.as_str()).collect()
}

#[tokio::test]
async fn daemon_persists_where_each_step_fell_in_the_text() {
    let studio = Studio::start().await;
    let turn = studio
        .run_turn(
            "thread-order",
            true,
            &[
                call("a"),
                update("a"),
                say("Primero «reviso» "),
                think("not part of the reply"),
                say("el proyecto ✓."),
                call("b"),
                call("c"),
                say(" Rendering all five slides for QA:"),
                // Finishing an earlier step does not move it.
                update("b"),
                call("d"),
                update("d"),
                // An update for a step never announced creates it where it arrived.
                say(" Almost there."),
                update("e"),
                update("c"),
                say(" Done."),
            ],
        )
        .await;
    assert_eq!(step_ids(&turn), ["a", "b", "c", "d", "e"]);
    assert_eq!(
        text_around_steps(&turn),
        [
            "",
            "Primero «reviso» el proyecto ✓.",
            "",
            " Rendering all five slides for QA:",
            " Almost there.",
            " Done.",
        ]
    );
    studio.stop().await;
}

/// `text_offset` marks where a step was first reported. An agent may announce the same step again
/// with a second `tool_call`; that changes the step, not its place, and never makes a second one.
///
/// `zonda-ui`'s `step_announced_again_shows_once_in_its_first_place_with_its_last_status` streams
/// the same turn and expects the same result, so a reload shows what the person saw live.
#[tokio::test]
async fn step_announced_again_is_one_step_in_its_first_place_with_its_last_status() {
    let call_again = |id: &str, status: &str| {
        json!({
            "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Step {id} again"),
            "status": status
        })
    };
    let studio = Studio::start().await;
    let turn = studio
        .run_turn(
            "thread-again",
            true,
            &[
                say("One."),
                call("a"),
                say("Two."),
                call("b"),
                say("Three."),
                call("a"),
                update("a"),
                // Announced again after it finished, already in its final state.
                call("c"),
                update("c"),
                say("Four."),
                update("b"),
                call_again("c", "failed"),
                say("Five."),
            ],
        )
        .await;
    assert_eq!(step_ids(&turn), ["a", "b", "c"], "each step shows once");
    assert_eq!(
        text_around_steps(&turn),
        ["One.", "Two.", "Three.", "Four.Five."],
        "a step stays where it was first reported"
    );
    let statuses: Vec<ToolCallStatus> = turn.steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        [
            ToolCallStatus::Completed,
            ToolCallStatus::Completed,
            ToolCallStatus::Failed,
        ],
        "each step has the last status the agent reported"
    );
    assert_eq!(turn.steps[2].title, "Step c again");
    // What a later announcement leaves out is still there.
    assert_eq!(turn.steps[2].kind.as_deref(), Some("execute"));
    assert_eq!(turn.steps[2].raw_input, Some(json!({ "command": "c" })));
    assert_eq!(turn.steps[2].raw_output, Some(json!({ "ok": true })));
    studio.stop().await;
}

#[tokio::test]
async fn redacting_secrets_keeps_every_step_in_place() {
    // One secret is longer than the redaction marker and one is shorter, so redaction both
    // shrinks and grows the text in front of a step.
    let long = "zonda-test-171-long-literal-secret-0123456789";
    let short = "k9Zq7";
    assert!(short.len() < REDACTED_VALUE.len() && REDACTED_VALUE.len() < long.len());

    let studio = Studio::start().await;
    studio.register_secrets(&[long, short]).await;
    let turn = studio
        .run_turn(
            "thread-scrub",
            true,
            &[
                say(&format!("Using {long} now ✓.")),
                call("a"),
                say(&format!("Then {short}, {short} and {long}.")),
                call("b"),
                call("c"),
                say("No secret here."),
                call("d"),
                // Secrets that touch a step on either side.
                say(short),
                call("e"),
                say(long),
                say(" End."),
            ],
        )
        .await;
    let raw = fs::read_to_string(studio.chat_file("thread-scrub")).expect("read chat file");
    for secret in [long, short] {
        assert!(!raw.contains(secret), "persisted chat leaks `{secret}`");
    }
    let r = REDACTED_VALUE;
    assert_eq!(step_ids(&turn), ["a", "b", "c", "d", "e"]);
    assert_eq!(
        text_around_steps(&turn),
        [
            format!("Using {r} now ✓."),
            format!("Then {r}, {r} and {r}."),
            String::new(),
            "No secret here.".to_string(),
            r.to_string(),
            format!("{r} End."),
        ]
    );
    studio.stop().await;
}

#[tokio::test]
async fn secret_split_around_steps_is_redacted_and_leaves_steps_between_its_neighbours() {
    let secret = "zonda-test-171-split-secret-ABCDEFGHIJ";
    let (head, rest) = secret.split_at(17);
    let (middle, tail) = rest.split_at(11);

    let studio = Studio::start().await;
    studio.register_secrets(&[secret]).await;
    let turn = studio
        .run_turn(
            "thread-split",
            true,
            &[
                say(&format!("Before {head}")),
                call("a"),
                say(middle),
                call("b"),
                say(&format!("{tail} after.")),
                call("c"),
                say(" End."),
            ],
        )
        .await;
    let raw = fs::read_to_string(studio.chat_file("thread-split")).expect("read chat file");
    for part in [secret, head, middle, tail] {
        assert!(
            !raw.contains(part),
            "persisted chat leaks `{part}` of a secret split by a tool call"
        );
    }
    assert_eq!(
        turn.assistant_text,
        format!("Before {REDACTED_VALUE} after. End.")
    );
    assert_eq!(step_ids(&turn), ["a", "b", "c"]);

    // The two steps fell inside the secret, so which side of the marker they land on is open;
    // they may not leave their neighbours or cut the marker in half.
    let segments = text_around_steps(&turn);
    assert!(segments[0].starts_with("Before "), "segments: {segments:?}");
    assert_eq!(segments[3], " End.");
    assert!(segments[2].ends_with(" after."), "segments: {segments:?}");
    assert_eq!(
        segments
            .iter()
            .filter(|s| s.contains(REDACTED_VALUE))
            .count(),
        1,
        "the redaction marker must stay whole in one segment: {segments:?}"
    );
    studio.stop().await;
}

#[tokio::test]
async fn v0_3_0_thread_reloads_and_continues_without_changing_its_old_turn() {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/chat_thread_v0_3_0.json");
    let raw = fs::read_to_string(&fixture).expect("read v0.3.0 fixture");
    let original: Value = serde_json::from_str(&raw).expect("parse v0.3.0 fixture");

    let studio = Studio::start().await;
    let file = studio.chat_file("thread-v030");
    fs::create_dir_all(file.parent().expect("chats dir")).expect("mkdir chats");
    fs::write(&file, &raw).expect("seed v0.3.0 thread");

    let loaded = studio
        .client
        .get_chat_thread(&studio.project_dir, "thread-v030")
        .await
        .expect("v0.3.0 thread loads through the daemon");
    assert_eq!(
        serde_json::to_value(&loaded.thread.turns).expect("turns to json"),
        original["turns"]
    );

    let turn = studio
        .run_turn(
            "thread-v030",
            false,
            &[say("New text."), call("n1"), say(" More.")],
        )
        .await;
    assert_eq!(text_around_steps(&turn), ["New text.", " More."]);

    let after: Value =
        serde_json::from_str(&fs::read_to_string(&file).expect("read thread")).expect("parse");
    assert_eq!(after["turns"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        after["turns"][0], original["turns"][0],
        "continuing an old thread must not touch its v0.3.0 turn"
    );
    studio.stop().await;
}
