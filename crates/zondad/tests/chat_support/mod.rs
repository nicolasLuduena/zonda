//! A temporary Studio with an in-process `zondad`, and an ACP agent that streams exactly what a
//! test tells it to and waits at gates the test opens, shared by the ticket #174 chat tests.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, CHATS_DIR_NAME, ChatThread, ChatTurn, ExternalMcpServer,
    McpTransport, TurnStatus,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, RunningDaemon, WsEventStream,
    WsServerMessage, start_daemon,
};

/// How long anything that has to happen may take on a loaded machine.
pub const PATIENCE: Duration = Duration::from_secs(20);

pub fn say(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

pub fn think(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } })
}

pub fn call(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Step {id}"),
        "kind": "execute", "status": "in_progress", "rawInput": { "command": id }
    })
}

pub fn update(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
        "rawOutput": { "ok": true }
    })
}

fn write_updates(path: &Path, updates: &[Value]) {
    let lines: String = updates
        .iter()
        .map(|update| {
            let frame = json!({
                "jsonrpc": "2.0", "method": "session/update",
                "params": { "sessionId": "sess-174", "update": update }
            });
            format!("{frame}\n")
        })
        .collect();
    fs::write(path, lines).expect("write agent updates");
}

/// An ACP stdio agent that answers a prompt by streaming its parts in order. It waits at a gate
/// before every part but the first, and at a last one before it ends the turn unless it was made
/// with [`ScriptedAgent::finishing`]. While it waits it reads nothing and ignores SIGTERM, so it
/// neither sees a cancel nor its stdin closing; it gives up when its folder is gone or after a
/// minute, so it never outlives a test for long.
pub struct ScriptedAgent {
    dir: PathBuf,
    program: PathBuf,
}

impl ScriptedAgent {
    /// Holds the turn open after the last part, until `open_gate(parts.len() + 1)`.
    pub fn held_open(dir: PathBuf, parts: &[Vec<Value>]) -> Self {
        Self::write(dir, parts, "")
    }

    /// Ends the turn right after the last part.
    pub fn finishing(dir: PathBuf, parts: &[Vec<Value>]) -> Self {
        let agent = Self::write(dir, parts, "");
        agent.open_gate(parts.len() + 1);
        agent
    }

    /// Like [`Self::finishing`] with one part, but waits a few milliseconds before each update,
    /// so that they do not arrive all at once.
    pub fn trickling(dir: PathBuf, updates: &[Value]) -> Self {
        let agent = Self::write(dir, &[updates.to_vec()], "sleep 0.004;");
        agent.open_gate(2);
        agent
    }

    fn write(dir: PathBuf, parts: &[Vec<Value>], pause: &str) -> Self {
        fs::create_dir_all(&dir).expect("agent dir");
        for (idx, updates) in parts.iter().enumerate() {
            write_updates(&dir.join(format!("part-{}", idx + 1)), updates);
        }
        let script = r#"#!/bin/sh
trap '' TERM
dir='DIR'
send() {
  if [ -z 'PAUSE' ]; then cat "$1"; return; fi
  while IFS= read -r update; do PAUSE printf '%s\n' "$update"; done < "$1"
}
wait_for() {
  tries=0
  while [ ! -f "$1" ]; do
    tries=$((tries + 1))
    if [ ! -d "$dir" ] || [ "$tries" -gt 1200 ]; then exit 0; fi
    sleep 0.05
  done
}
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-174"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      send "$dir/part-1"
      part=2
      while [ -f "$dir/part-$part" ]; do
        wait_for "$dir/gate-$part"
        send "$dir/part-$part"
        part=$((part + 1))
      done
      wait_for "$dir/gate-$part"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      if [ -f "$dir/late" ]; then send "$dir/late"; fi ;;
  esac
done
"#
        .replace("PAUSE", pause)
        .replace("DIR", &dir.to_string_lossy());
        let program = dir.join("agent.sh");
        fs::write(&program, script).expect("write agent");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod agent");
        Self { dir, program }
    }

    pub fn open_gate(&self, part: usize) {
        fs::write(self.dir.join(format!("gate-{part}")), "").expect("open gate");
    }

    /// Makes the agent go on streaming `updates` after it has ended the turn.
    pub fn send_after_the_end(&self, updates: &[Value]) {
        write_updates(&self.dir.join("late"), updates);
    }

    fn program(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }
}

/// A chat client on one Project of a running daemon.
pub struct Chats {
    pub client: DaemonClient,
    pub project_dir: PathBuf,
}

impl Chats {
    pub fn file(&self, thread_id: &str) -> PathBuf {
        self.project_dir
            .join(".zonda")
            .join(CHATS_DIR_NAME)
            .join(format!("{thread_id}.json"))
    }

    pub fn write_file(&self, thread_id: &str, bytes: &[u8]) {
        let file = self.file(thread_id);
        fs::create_dir_all(file.parent().expect("chats dir")).expect("mkdir chats");
        fs::write(file, bytes).expect("write chat file");
    }

    pub fn saved(&self, thread_id: &str) -> ChatThread {
        let raw = fs::read_to_string(self.file(thread_id)).expect("read chat file");
        serde_json::from_str(&raw).expect("parse chat file")
    }

    pub async fn get(&self, thread_id: &str) -> ChatThread {
        self.client
            .get_chat_thread(&self.project_dir, thread_id)
            .await
            .unwrap_or_else(|err| panic!("get `{thread_id}`: {err}"))
            .thread
    }

    pub async fn start(&self, thread_id: &str, agent: &ScriptedAgent) {
        self.client
            .start_chat_thread(&ChatStartRequest {
                project_dir: self.project_dir.to_string_lossy().into_owned(),
                profile: AgentProfileKind::Mock,
                thread_id: Some(thread_id.to_string()),
                title: None,
                program: Some(agent.program()),
                args: None,
            })
            .await
            .expect("start thread");
    }

    pub fn prompt_request(&self, thread_id: &str, agent: &ScriptedAgent) -> ChatPromptRequest {
        ChatPromptRequest {
            project_dir: self.project_dir.to_string_lossy().into_owned(),
            thread_id: thread_id.to_string(),
            prompt: "Go".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: Some(agent.program()),
            args: None,
            workspace_context: None,
        }
    }

    /// Sends a prompt to `agent` and returns the id of the turn it started.
    pub async fn prompt(&self, thread_id: &str, agent: &ScriptedAgent) -> String {
        self.client
            .send_chat_prompt(&self.prompt_request(thread_id, agent))
            .await
            .expect("send prompt")
            .turn_id
    }

    pub async fn listen(&self) -> Listener {
        let mut ws = self
            .client
            .connect_ws(Some(&self.project_dir))
            .await
            .expect("connect ws");
        let hello = ws.next_message().await;
        assert!(matches!(hello, Some(Ok(WsServerMessage::Hello { .. }))));
        Listener { ws }
    }

    /// Runs a whole turn with an agent that says `text`, and checks that it completes.
    pub async fn run_turn(&self, thread_id: &str, agent_dir: PathBuf, text: &str) -> ChatTurn {
        let agent = ScriptedAgent::finishing(agent_dir, &[vec![say(text)]]);
        let mut events = self.listen().await;
        let turn_id = self.prompt(thread_id, &agent).await;
        events.until_end(&turn_id).await;
        let turn = turn(&self.get(thread_id).await, &turn_id).clone();
        assert_eq!(turn.status, TurnStatus::Completed, "{:?}", turn.error);
        assert_eq!(turn.assistant_text, text);
        turn
    }

    /// Reads the thread through the daemon until `done` accepts it. What a read returns may lag
    /// behind the stream, but not for long.
    pub async fn get_until(
        &self,
        thread_id: &str,
        what: &str,
        done: impl Fn(&ChatThread) -> bool,
    ) -> ChatThread {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let thread = self.get(thread_id).await;
            if done(&thread) {
                return thread;
            }
            assert!(
                Instant::now() < deadline,
                "a read never showed {what}; last: {:#?}",
                thread.turns.last()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Reads the chat file until `done` accepts it.
    pub async fn saved_until(
        &self,
        thread_id: &str,
        what: &str,
        done: impl Fn(&ChatThread) -> bool,
    ) -> ChatThread {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let thread = self.saved(thread_id);
            if done(&thread) {
                return thread;
            }
            assert!(
                Instant::now() < deadline,
                "the chat file never held {what}; last: {:#?}",
                thread.turns.last()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The agent events a WebSocket client receives.
pub struct Listener {
    ws: WsEventStream,
}

impl Listener {
    /// The next agent event of any turn, as `(turn id, sequence, event)`.
    pub async fn next(&mut self) -> (String, u64, AgentEvent) {
        loop {
            let message = tokio::time::timeout(PATIENCE, self.ws.next_message())
                .await
                .expect("no agent event arrived")
                .expect("ws open")
                .expect("ws decode");
            if let WsServerMessage::AgentEvent {
                turn_id,
                sequence,
                event,
                ..
            } = message
            {
                return (turn_id, sequence, event);
            }
        }
    }

    /// Everything of `turn_id` up to and including the first event `last` accepts.
    pub async fn until(
        &mut self,
        turn_id: &str,
        last: impl Fn(&AgentEvent) -> bool,
    ) -> Vec<(u64, AgentEvent)> {
        let mut seen = Vec::new();
        loop {
            let (id, sequence, event) = self.next().await;
            if id != turn_id {
                continue;
            }
            let done = last(&event);
            seen.push((sequence, event));
            if done {
                return seen;
            }
        }
    }

    pub async fn until_step(&mut self, turn_id: &str, step: &str) -> Vec<(u64, AgentEvent)> {
        self.until(
            turn_id,
            |event| matches!(event, AgentEvent::ToolCall(call) if call.tool_call_id == step),
        )
        .await
    }

    pub async fn until_end(&mut self, turn_id: &str) -> Vec<(u64, AgentEvent)> {
        self.until(turn_id, is_end).await
    }
}

pub fn is_end(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
    )
}

/// What a client shows after applying `events` to a turn, as [`shown`] tells it.
pub fn follow<'a>(
    mut shown: Vec<String>,
    events: impl IntoIterator<Item = &'a (u64, AgentEvent)>,
) -> Vec<String> {
    for (_, event) in events {
        match event {
            AgentEvent::MessageChunk { text } => match shown.last_mut() {
                Some(last) if !last.starts_with('#') => last.push_str(text),
                _ => shown.push(text.clone()),
            },
            AgentEvent::ToolCall(step) => shown.push(format!("#{}", step.tool_call_id)),
            _ => {}
        }
    }
    shown
}

/// A turn from top to bottom: `"#id"` for a step, the text itself for what came between steps.
pub fn shown(turn: &ChatTurn) -> Vec<String> {
    let text = turn.assistant_text.as_str();
    let mut out = Vec::new();
    let mut from = 0usize;
    for step in &turn.steps {
        let id = &step.tool_call_id;
        let at = step
            .text_offset
            .and_then(|offset| usize::try_from(offset).ok())
            .unwrap_or_else(|| panic!("step `{id}` lost its position"));
        let before = text
            .get(from..at)
            .unwrap_or_else(|| panic!("step `{id}` at {at} is not a position in {text:?}"));
        if !before.is_empty() {
            out.push(before.to_string());
        }
        out.push(format!("#{id}"));
        from = at;
    }
    if from < text.len() {
        out.push(text[from..].to_string());
    }
    out
}

pub fn turn<'a>(thread: &'a ChatThread, turn_id: &str) -> &'a ChatTurn {
    thread
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)
        .unwrap_or_else(|| panic!("thread `{}` has no turn `{turn_id}`", thread.id))
}

/// The turn was cut short and says so.
pub fn assert_interrupted(turn: &ChatTurn) {
    assert!(
        matches!(turn.status, TurnStatus::Failed | TurnStatus::Cancelled),
        "an interrupted turn must not be left as {:?}",
        turn.status
    );
    assert!(turn.completed_at.is_some(), "an ended turn has an end time");
}

pub fn daemon_config(root: &Path) -> DaemonConfig {
    DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: root.join("rt"),
        config_dir: Some(root.join("cfg")),
        projects_dir: Some(root.join("projects")),
    }
}

pub struct Studio {
    pub chats: Chats,
    daemon: RunningDaemon,
    tmp: TempDir,
}

impl Studio {
    pub async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let daemon = start_daemon(daemon_config(tmp.path()))
            .await
            .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        let project = client
            .new_project("Recovery", Some(&tmp.path().join("project")), None, None)
            .await
            .expect("create project");
        Self {
            chats: Chats {
                client,
                project_dir: PathBuf::from(project.project_dir),
            },
            daemon,
            tmp,
        }
    }

    /// A folder for one agent.
    pub fn agent_dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join("agents").join(name)
    }

    /// Shuts the daemon down the normal way and starts another one on the same folders.
    pub async fn restart(self) -> Self {
        self.daemon.shutdown().await.expect("shutdown daemon");
        let daemon = start_daemon(daemon_config(self.tmp.path()))
            .await
            .expect("restart daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        client
            .open_project(&self.chats.project_dir, None)
            .await
            .expect("reopen project");
        Self {
            chats: Chats {
                client,
                project_dir: self.chats.project_dir,
            },
            daemon,
            tmp: self.tmp,
        }
    }

    pub async fn stop(self) {
        self.daemon.shutdown().await.expect("shutdown daemon");
    }

    /// Registers an enabled external MCP server whose configuration holds `secrets`, so the
    /// daemon must keep them out of everything it saves.
    pub async fn register_secrets(&self, secrets: &[&str]) {
        let headers: BTreeMap<String, String> = secrets
            .iter()
            .enumerate()
            .map(|(idx, secret)| (format!("X-Secret-{idx}"), (*secret).to_string()))
            .collect();
        self.chats
            .client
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
}
