//! Ticket #174, headless: the real UI keeps a running turn whole when the person looks at another
//! chat, when the connection drops or loses a message, and when the daemon has already finished
//! the turn; it opens a chat a crash left behind ready for use, and keeps its list of chats and
//! says what it could not load.
//!
//! The UI talks to a real `zondad` through a [`Wire`] that a test can hold up or cut, and the
//! agent streams its parts when the test opens their gates, so every "in the middle of a turn" is
//! a state both sides wait in rather than a matter of timing.
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_ui::daemon::{DaemonConnection, DiscoveryRecord};

/// How long anything that has to happen may take on a loaded machine.
const PATIENCE: Duration = Duration::from_secs(20);

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn ensure_zondad() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && Path::new(&explicit).is_file()
    {
        return PathBuf::from(explicit);
    }
    let current = std::env::current_exe().expect("current_exe");
    let profile_dir = current
        .parent()
        .and_then(Path::parent)
        .expect("test binaries live in <profile>/deps");
    let candidate = profile_dir.join("zondad");
    if !candidate.is_file() {
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        if profile_dir.ends_with("release") {
            cmd.arg("--release");
        }
        assert!(cmd.status().expect("build zondad").success());
    }
    candidate
}

// ---------------------------------------------------------------------------------------------
// Wire: what lies between the UI and the daemon.
// ---------------------------------------------------------------------------------------------

/// Called with the path and body of each request before it is passed on. It may block to hold the
/// request up; `false` refuses it with an error 500.
type OnRequest = Box<dyn Fn(&str, &str) -> bool + Send + Sync>;
/// Whether the UI gets this WebSocket message.
type KeepMessage = Box<dyn Fn(&str) -> bool + Send + Sync>;

struct Rules {
    on_request: OnRequest,
    keep_message: KeepMessage,
}

struct Wire {
    port: u16,
    websockets: Arc<Mutex<Vec<TcpStream>>>,
}

impl Wire {
    fn to(daemon_port: u16, rules: Rules) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind wire");
        let port = listener.local_addr().expect("wire addr").port();
        let websockets = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&websockets);
        let rules = Arc::new(rules);
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (rules, websockets) = (Arc::clone(&rules), Arc::clone(&shared));
                std::thread::spawn(move || {
                    // An error here is one side hanging up.
                    let _ = pass_on(client, port, daemon_port, &rules, &websockets);
                });
            }
        });
        Self { port, websockets }
    }

    fn cut_websockets(&self) {
        for socket in self.websockets.lock().expect("websockets").drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

fn read_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    String::from_utf8(head).map_err(std::io::Error::other)
}

fn pass_on(
    mut client: TcpStream,
    wire_port: u16,
    daemon_port: u16,
    rules: &Rules,
    websockets: &Mutex<Vec<TcpStream>>,
) -> std::io::Result<()> {
    let head = read_head(&mut client)?;
    let path = head.split(' ').nth(1).unwrap_or_default().to_string();
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| {
            value.trim().parse().expect("content length")
        });
    let mut body = vec![0u8; length];
    client.read_exact(&mut body)?;
    if !(rules.on_request)(&path, &String::from_utf8_lossy(&body)) {
        let error = r#"{"error":"refused by the test"}"#;
        return write!(
            client,
            "HTTP/1.1 500 Internal Server Error\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{error}",
            error.len()
        );
    }

    let mut daemon = TcpStream::connect(("127.0.0.1", daemon_port))?;
    let mut head = head.replace(
        &format!("127.0.0.1:{wire_port}"),
        &format!("127.0.0.1:{daemon_port}"),
    );
    let is_websocket = path.starts_with("/v1/ws");
    if !is_websocket {
        head = head.replacen("\r\n", "\r\nconnection: close\r\n", 1);
    }
    daemon.write_all(head.as_bytes())?;
    daemon.write_all(&body)?;
    if !is_websocket {
        std::io::copy(&mut daemon, &mut client)?;
        return Ok(());
    }

    websockets
        .lock()
        .expect("websockets")
        .extend([client.try_clone()?, daemon.try_clone()?]);
    let (mut from_client, mut to_daemon) = (client.try_clone()?, daemon.try_clone()?);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from_client, &mut to_daemon);
        let _ = to_daemon.shutdown(Shutdown::Both);
    });
    let answer = read_head(&mut daemon)?;
    client.write_all(answer.as_bytes())?;
    loop {
        // An unmasked, unfragmented frame, which is all `zondad` sends (RFC 6455, 5.2).
        let mut frame = vec![0u8; 2];
        daemon.read_exact(&mut frame)?;
        let extra = match frame[1] {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        frame.resize(2 + extra, 0);
        daemon.read_exact(&mut frame[2..])?;
        let length = match extra {
            0 => usize::from(frame[1]),
            _ => frame[2..]
                .iter()
                .fold(0, |sum, byte| (sum << 8) | usize::from(*byte)),
        };
        let mut payload = vec![0u8; length];
        daemon.read_exact(&mut payload)?;
        let is_text = frame[0] & 0x0f == 1;
        if !is_text || (rules.keep_message)(&String::from_utf8_lossy(&payload)) {
            frame.extend(payload);
            client.write_all(&frame)?;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Studio: one temporary project, its daemon, a scripted agent and headless runs of the UI.
// ---------------------------------------------------------------------------------------------

fn say(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

fn call(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Step {id}"),
        "kind": "execute", "status": "completed"
    })
}

struct Studio {
    tmp: TempDir,
    zondad: PathBuf,
    daemon: Mutex<Child>,
    record: DiscoveryRecord,
    project_dir: PathBuf,
}

impl Studio {
    /// `parts` is what the agent streams for a prompt: the first part at once, each later one when
    /// its gate opens. The turn ends after the last part.
    fn new(parts: &[&[Value]]) -> Arc<Self> {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path();
        let (project_dir, doc) = init_project_in_dir(
            &root.join("projects/resync"),
            "Resync",
            "2026-12-22T00:00:00Z",
        )
        .expect("project");
        save_project_dir(&project_dir, &doc).expect("save project");
        fs::create_dir_all(project_dir.join(".zonda/chats")).expect("chats dir");
        write_agent(root, parts);

        let zondad = ensure_zondad();
        let mut daemon = Command::new(&zondad)
            .env("ZONDA_MOCK_ACP_BIN", root.join("agent.sh"))
            .env("ZONDA_RUNTIME_DIR", root.join("runtime"))
            .env("ZONDA_CONFIG_DIR", root.join("config"))
            .env("ZONDA_PROJECTS_DIR", root.join("projects"))
            .env("ZONDA_DAEMON_BIND", "127.0.0.1:0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn zondad");
        let deadline = Instant::now() + PATIENCE;
        let record = loop {
            if let Ok(record) = DiscoveryRecord::read_from_dir(&root.join("runtime")) {
                break record;
            }
            if Instant::now() > deadline {
                let _ = daemon.kill();
                panic!("zondad did not come up");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Arc::new(Self {
            zondad,
            daemon: Mutex::new(daemon),
            record,
            project_dir,
            tmp,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn open_gate(&self, part: usize) {
        fs::write(self.path(&format!("gate-{part}")), "").expect("open gate");
    }

    fn wait_for_sent(&self, part: usize) {
        wait_until("the agent to send its next part", || {
            self.path(&format!("sent-{part}")).exists()
        });
    }

    fn chat_file(&self, id: &str) -> PathBuf {
        self.project_dir
            .join(".zonda/chats")
            .join(format!("{id}.json"))
    }

    fn saved_turn(&self, id: &str) -> Value {
        let raw = fs::read_to_string(self.chat_file(id)).expect("read chat file");
        let thread: Value = serde_json::from_str(&raw).expect("parse chat file");
        thread["turns"][0].clone()
    }

    fn seed_thread(&self, id: &str, turns: &Value) {
        let thread = json!({
            "schema_version": 1, "id": id, "project_dir": self.project_dir, "profile": "mock",
            "title": id, "created_at": "2026-12-22T10:00:00Z",
            "updated_at": "2026-12-22T10:00:00Z", "turns": turns
        });
        fs::write(self.chat_file(id), thread.to_string()).expect("seed chat");
    }

    fn kill_daemon(&self) {
        let mut daemon = self.daemon.lock().expect("daemon");
        let _ = daemon.kill();
        let _ = daemon.wait();
    }

    /// Puts a wire between the UI and the daemon; the UI finds it in the returned runtime folder.
    fn wire(&self, rules: Rules) -> (Wire, PathBuf) {
        let wire = Wire::to(self.record.port, rules);
        let runtime_dir = self.path("ui-runtime");
        fs::create_dir_all(&runtime_dir).expect("ui runtime dir");
        fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).expect("chmod dir");
        let record = DiscoveryRecord {
            port: wire.port,
            ..self.record.clone()
        };
        let file = runtime_dir.join("daemon.json");
        fs::write(&file, "").expect("create discovery record");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("chmod record");
        fs::write(
            &file,
            serde_json::to_string(&record).expect("serialize record"),
        )
        .expect("write discovery record");
        (wire, runtime_dir)
    }

    /// Runs the UI on `thread` with a prompt ready to send. `script` alternates between what to
    /// do and what to wait for; the element tree is captured after each [`Do::Look`].
    fn run(&self, runtime_dir: &Path, thread: &str, locale: &str, script: &[Do]) -> Vec<Tree> {
        let mut events = Vec::new();
        let mut looks = Vec::new();
        let mut t = 0.0;
        for step in script {
            t += 0.1;
            match step {
                Do::Tap(key) => events.push(json!({
                    "t": t, "type": "tap", "key": key, "hold": 0.02, "wait_s": PATIENCE.as_secs()
                })),
                Do::WaitFor(key) => events.push(json!({
                    "t": t, "type": "move", "key": key, "wait_s": PATIENCE.as_secs()
                })),
                // Rows that were removed stay in the tree until their exit animation is over.
                Do::Look => {
                    t += 1.0;
                    looks.push(format!("{t:.3}"));
                }
            }
        }
        let script_path = self.path("script.json");
        fs::write(&script_path, Value::from(events).to_string()).expect("write script");
        let tree = self.path("tree.json");
        let out = Command::new(env!("CARGO_BIN_EXE_zonda-ui"))
            .env("ZONDA_DAEMON_BIN", &self.zondad)
            .env("ZONDA_MOCK_ACP_BIN", self.path("agent.sh"))
            .arg("--script")
            .arg(&script_path)
            .arg("--tree")
            .arg(&tree)
            .args(["--tree-at", &looks.join(",")])
            .arg("--settle")
            .args(["--fps", "60", "--at", &format!("{:.3}", t + 0.1)])
            .args(["--", "--runtime-dir"])
            .arg(runtime_dir)
            .arg("--config-dir")
            .arg(self.path("config"))
            .arg("--projects-dir")
            .arg(self.path("projects"))
            .arg("--project")
            .arg(&self.project_dir)
            .args(["--layout", "chat-first", "--locale", locale])
            .args(["--chat-profile", "mock", "--chat-thread", thread])
            .args(["--chat-prompt", "Go"])
            .output()
            .expect("run zonda-ui");
        assert!(
            out.status.success(),
            "zonda-ui failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        (0..looks.len())
            .map(|n| Tree::read(&self.look(n)))
            .collect()
    }

    /// The file that appears when the running script reaches its look number `n`.
    fn look(&self, n: usize) -> PathBuf {
        self.path(&format!("tree.{n}.json"))
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.kill_daemon();
        // The UI starts its own daemon when it finds this one dead.
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.path("runtime")).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

/// While the agent waits at a gate it reads nothing. It gives up when its folder is gone or after
/// a minute, so it never outlives a test for long.
fn write_agent(dir: &Path, parts: &[&[Value]]) {
    for (idx, updates) in parts.iter().enumerate() {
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
        fs::write(dir.join(format!("part-{}", idx + 1)), lines).expect("write agent part");
    }
    let script = r#"#!/bin/sh
dir='DIR'
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-174"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      cat "$dir/part-1"
      part=2
      while [ -f "$dir/part-$part" ]; do
        tries=0
        while [ ! -f "$dir/gate-$part" ]; do
          tries=$((tries + 1))
          if [ ! -d "$dir" ] || [ "$tries" -gt 1200 ]; then exit 0; fi
          sleep 0.05
        done
        cat "$dir/part-$part"
        : > "$dir/sent-$part"
        part=$((part + 1))
      done
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#
    .replace("DIR", &dir.to_string_lossy());
    let program = dir.join("agent.sh");
    fs::write(&program, script).expect("write agent");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod agent");
}

enum Do {
    Tap(&'static str),
    WaitFor(&'static str),
    Look,
}

/// The element tree Rune wrote for one moment.
struct Tree(Vec<Value>);

impl Tree {
    fn read(path: &Path) -> Self {
        let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let tree: Value = serde_json::from_str(&raw).expect("parse tree");
        assert_eq!(tree["warnings"], json!([]), "{}", path.display());
        let elements = tree["elements"].as_array().expect("elements");
        Self(
            elements
                .iter()
                .filter(|el| el["exiting"] != json!(true))
                .cloned()
                .collect(),
        )
    }

    fn has(&self, key: &str) -> bool {
        self.0.iter().any(|el| el["key"] == key)
    }

    /// All text drawn in the element `key`, from top to bottom.
    fn text_in(&self, key: &str) -> Option<String> {
        let path = self.0.iter().find(|el| el["key"] == key)?["path"].as_str()?;
        let texts: Vec<&str> = self
            .0
            .iter()
            .filter(|el| {
                el["path"].as_str().is_some_and(|p| {
                    p.strip_prefix(path)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            })
            .filter_map(|el| el["text"].as_str())
            .collect();
        Some(texts.join(" "))
    }

    /// Turn `idx` from top to bottom: `"#id"` for a step, the text itself for what came between.
    fn turn(&self, idx: usize) -> Vec<String> {
        let markdown = format!("chat-turn-markdown-{idx}");
        let turn = format!("chat-turn-{idx}");
        let Some(root) = self.0.iter().find(|el| el["key"] == turn) else {
            panic!("turn {idx} is not on screen");
        };
        let root = format!("{}/", root["path"].as_str().expect("path"));
        self.0
            .iter()
            .filter(|el| el["path"].as_str().is_some_and(|p| p.starts_with(&root)))
            .filter_map(|el| {
                let key = el["key"].as_str()?;
                if let Some(id) = key.strip_prefix("chat-step-card-") {
                    return Some(format!("#{id}"));
                }
                let is_text = key == markdown || key.starts_with(&format!("{markdown}-"));
                is_text.then(|| self.text_in(key)).flatten()
            })
            .collect()
    }

    fn is_running(&self) -> bool {
        self.has("chat-cancel-btn")
    }
}

fn pass_everything() -> Rules {
    Rules {
        on_request: Box::new(|_, _| true),
        keep_message: Box::new(|_| true),
    }
}

/// A finished turn with one step, so that the script can wait for `chat-step-card-<step>`.
fn finished_turn(text: &str, step: &str) -> Value {
    json!([{
        "turn_id": "turn-1", "turn_index": 1, "prompt": "Earlier", "assistant_text": text,
        "steps": [{ "tool_call_id": step, "title": "Earlier step", "status": "completed" }],
        "status": "completed", "stop_reason": "end_turn",
        "started_at": "2026-12-22T10:00:00Z", "completed_at": "2026-12-22T10:00:09Z"
    }])
}

// ---------------------------------------------------------------------------------------------

#[test]
fn looking_at_another_chat_during_a_turn_loses_none_of_it() {
    let studio = Studio::new(&[
        &[say("One."), call("m1")],
        &[say("Two."), call("m2")],
        &[say("Three."), call("m3")],
        &[say("Four.")],
    ]);
    studio.seed_thread("thread-b", &finished_turn("Something else.", "b1"));

    let on_b = Arc::new(AtomicBool::new(false));
    let on_request = {
        let (studio, on_b) = (Arc::downgrade(&studio), Arc::clone(&on_b));
        move |path: &str, body: &str| {
            let studio = studio.upgrade().expect("studio");
            if path == "/v1/chats/get" && body.contains("thread-b") {
                on_b.store(true, Ordering::SeqCst);
            }
            // The UI comes back only after the agent has gone on without it.
            if path == "/v1/chats/get" && body.contains("thread-a") && on_b.load(Ordering::SeqCst) {
                studio.wait_for_sent(2);
            }
            true
        }
    };
    let (_wire, runtime_dir) = studio.wire(Rules {
        on_request: Box::new(on_request),
        ..pass_everything()
    });
    let gates = {
        let studio = Arc::clone(&studio);
        std::thread::spawn(move || {
            for look in 0..3 {
                wait_until("the script to get on", || studio.look(look).exists());
                studio.open_gate(look + 2);
            }
        })
    };
    let looks = studio.run(
        &runtime_dir,
        "thread-a",
        "en",
        &[
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Tap("chat-thread-item-thread-b"),
            Do::WaitFor("chat-step-card-b1"),
            Do::Look,
            Do::Tap("chat-thread-item-thread-a"),
            Do::WaitFor("chat-step-card-m2"),
            Do::Look,
            Do::WaitFor("chat-step-card-m3"),
            Do::Look,
            Do::WaitFor("chat-turn-status-completed-0"),
            Do::Look,
        ],
    );
    gates.join().expect("gates");

    assert_eq!(looks[0].turn(0), ["#b1", "Something else."]);
    assert!(!looks[0].is_running(), "the other chat is free");
    assert_eq!(looks[1].turn(0), ["One.", "#m1", "Two.", "#m2"]);
    assert!(looks[1].is_running());
    assert_eq!(
        looks[2].turn(0),
        ["One.", "#m1", "Two.", "#m2", "Three.", "#m3"]
    );
    assert!(looks[2].is_running());
    assert_eq!(
        looks[3].turn(0),
        ["One.", "#m1", "Two.", "#m2", "Three.", "#m3", "Four."]
    );
    assert!(!looks[3].is_running());
    assert_eq!(
        studio.saved_turn("thread-a")["assistant_text"],
        "One.Two.Three.Four."
    );
}

#[test]
fn a_dropped_connection_during_a_turn_loses_none_of_it() {
    let studio = Studio::new(&[
        &[say("One."), call("m1")],
        &[say("Two."), call("m2")],
        &[say("Three."), call("m3")],
        &[say("Four.")],
    ]);
    let is_cut = Arc::new(AtomicBool::new(false));
    let on_request = {
        let (studio, is_cut) = (Arc::downgrade(&studio), Arc::clone(&is_cut));
        move |path: &str, _: &str| {
            // The UI gets its connection back only after the agent has gone on without it.
            if path.starts_with("/v1/ws") && is_cut.load(Ordering::SeqCst) {
                studio.upgrade().expect("studio").wait_for_sent(2);
            }
            true
        }
    };
    let (wire, runtime_dir) = studio.wire(Rules {
        on_request: Box::new(on_request),
        ..pass_everything()
    });
    let steps = {
        let studio = Arc::clone(&studio);
        std::thread::spawn(move || {
            wait_until("the script to get on", || studio.look(0).exists());
            is_cut.store(true, Ordering::SeqCst);
            wire.cut_websockets();
            studio.open_gate(2);
            for look in 1..3 {
                wait_until("the script to get on", || studio.look(look).exists());
                studio.open_gate(look + 2);
            }
        })
    };
    let looks = studio.run(
        &runtime_dir,
        "thread-a",
        "en",
        &[
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Look,
            Do::WaitFor("chat-step-card-m2"),
            Do::Look,
            Do::WaitFor("chat-step-card-m3"),
            Do::Look,
            Do::WaitFor("chat-turn-status-completed-0"),
            Do::Look,
        ],
    );
    steps.join().expect("steps");

    assert_eq!(looks[1].turn(0), ["One.", "#m1", "Two.", "#m2"]);
    assert!(looks[1].is_running());
    assert_eq!(
        looks[2].turn(0),
        ["One.", "#m1", "Two.", "#m2", "Three.", "#m3"]
    );
    assert_eq!(
        looks[3].turn(0),
        ["One.", "#m1", "Two.", "#m2", "Three.", "#m3", "Four."]
    );
    assert!(!looks[3].is_running());
}

/// The second text and step never reach the UI, but the end of the turn does.
#[test]
fn a_finished_turn_shows_everything_the_daemon_saved() {
    let studio = Studio::new(&[&[
        say("One."),
        call("m1"),
        say("Two."),
        call("m2"),
        say("Three."),
    ]]);
    let (_wire, runtime_dir) = studio.wire(Rules {
        keep_message: Box::new(|message| !message.contains("Two.") && !message.contains("\"m2\"")),
        ..pass_everything()
    });
    let looks = studio.run(
        &runtime_dir,
        "thread-a",
        "en",
        &[
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-turn-status-completed-0"),
            Do::WaitFor("chat-step-card-m2"),
            Do::Look,
        ],
    );
    assert_eq!(looks[0].turn(0), ["One.", "#m1", "Two.", "#m2", "Three."]);
    assert!(!looks[0].is_running());
}

/// The UI never hears that the turn is over; the answer to Cancel tells it that nothing runs.
///
/// The cancel waits for the end message itself, not for the chat file: the daemon saves the turn a
/// moment earlier, when it still answers that there is a turn to cancel.
#[test]
fn cancelling_a_turn_that_is_already_over_shows_its_end_and_frees_the_chat() {
    let studio = Studio::new(&[&[say("One."), call("m1")], &[say("Two."), call("m2")]]);
    let is_deaf = Arc::new(AtomicBool::new(false));
    let is_end_lost = Arc::new(AtomicBool::new(false));
    let on_request = {
        let (studio, is_deaf) = (Arc::downgrade(&studio), Arc::clone(&is_deaf));
        let is_end_lost = Arc::clone(&is_end_lost);
        move |path: &str, _: &str| {
            if path == "/v1/chats/cancel" {
                is_deaf.store(true, Ordering::SeqCst);
                studio.upgrade().expect("studio").open_gate(2);
                wait_until("the end of the turn to get lost", || {
                    is_end_lost.load(Ordering::SeqCst)
                });
            }
            true
        }
    };
    let keep_message = move |message: &str| {
        let is_lost = is_deaf.load(Ordering::SeqCst);
        if is_lost && message.contains("\"turn_completed\"") {
            is_end_lost.store(true, Ordering::SeqCst);
        }
        !is_lost
    };
    let (_wire, runtime_dir) = studio.wire(Rules {
        on_request: Box::new(on_request),
        keep_message: Box::new(keep_message),
    });
    let looks = studio.run(
        &runtime_dir,
        "thread-a",
        "en",
        &[
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Tap("chat-cancel-btn"),
            Do::WaitFor("chat-turn-status-completed-0"),
            Do::Look,
        ],
    );
    assert_eq!(looks[0].turn(0), ["One.", "#m1", "Two.", "#m2"]);
    assert!(looks[0].has("chat-send-btn") && !looks[0].is_running());
}

#[test]
fn a_chat_whose_daemon_was_killed_keeps_its_text_and_is_free_again() {
    let studio = Studio::new(&[&[say("One."), call("m1")], &[say("Never sent.")]]);
    studio.seed_thread("thread-b", &finished_turn("Something else.", "b1"));
    let killer = {
        let studio = Arc::clone(&studio);
        std::thread::spawn(move || {
            wait_until("the script to get on", || studio.look(0).exists());
            // Killed even if nothing was ever saved, so that the UI goes on and shows the result.
            let deadline = Instant::now() + PATIENCE / 2;
            while studio.saved_turn("thread-a")["steps"] == json!([]) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            studio.kill_daemon();
        })
    };
    // Coming back to the chat makes the UI start a new daemon and read the chat from disk.
    let looks = studio.run(
        &studio.path("runtime"),
        "thread-a",
        "en",
        &[
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Look,
            Do::WaitFor("chat-send-btn"),
            Do::Tap("chat-thread-item-thread-b"),
            Do::WaitFor("chat-step-card-b1"),
            Do::Tap("chat-thread-item-thread-a"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Look,
        ],
    );
    killer.join().expect("killer");
    let last = looks.last().expect("a look");
    assert_eq!(last.turn(0), ["One.", "#m1"]);
    assert!(last.has("chat-send-btn") && !last.is_running());
}

#[test]
fn a_chat_a_crash_left_running_opens_ready_for_the_next_prompt() {
    let studio = Studio::new(&[&[say("Next."), call("m1")]]);
    studio.seed_thread(
        "thread-a",
        &json!([{
            "turn_id": "turn-1", "turn_index": 1, "prompt": "Earlier",
            "assistant_text": "Half an ans",
            "steps": [{
                "tool_call_id": "cut", "title": "Cut off", "status": "in_progress",
                "text_offset": 4
            }],
            "status": "running", "started_at": "2026-12-22T10:00:00Z"
        }]),
    );
    let looks = studio.run(
        &studio.path("runtime"),
        "thread-a",
        "en",
        &[
            Do::WaitFor("chat-step-card-cut"),
            Do::Look,
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-turn-status-completed-1"),
            Do::Look,
        ],
    );
    assert!(!looks[0].is_running());
    for look in &looks {
        assert_eq!(look.turn(0), ["Half", "#cut", "an ans"]);
    }
    assert_eq!(looks[1].turn(1), ["Next.", "#m1"]);
}

#[test]
fn a_list_that_cannot_be_refreshed_stays_on_screen() {
    let studio = Studio::new(&[&[say("One."), call("m1")]]);
    for (id, step) in [("thread-a", "a1"), ("thread-b", "b1"), ("thread-c", "c1")] {
        studio.seed_thread(id, &finished_turn("Earlier.", step));
    }
    let refused = Arc::new(AtomicUsize::new(0));
    let on_request = {
        let (studio, refused) = (Arc::downgrade(&studio), Arc::clone(&refused));
        move |path: &str, _: &str| {
            if path != "/v1/chats/list" || !studio.upgrade().expect("studio").look(0).exists() {
                return true;
            }
            refused.fetch_add(1, Ordering::SeqCst);
            false
        }
    };
    let (_wire, runtime_dir) = studio.wire(Rules {
        on_request: Box::new(on_request),
        ..pass_everything()
    });
    let looks = studio.run(
        &runtime_dir,
        "thread-a",
        "en",
        &[
            Do::WaitFor("chat-step-card-a1"),
            Do::Look,
            Do::Tap("chat-thread-item-thread-b"),
            Do::WaitFor("chat-step-card-b1"),
            Do::Look,
            Do::Tap("chat-send-btn"),
            Do::WaitFor("chat-step-card-m1"),
            Do::Look,
            Do::Tap("chat-new-thread-btn"),
            Do::WaitFor("chat-thread-empty"),
            Do::Look,
        ],
    );
    assert!(refused.load(Ordering::SeqCst) > 0, "no refresh was refused");
    for (n, look) in looks.iter().enumerate() {
        for id in ["thread-a", "thread-b", "thread-c"] {
            assert!(
                look.has(&format!("chat-thread-item-{id}")),
                "`{id}` is gone from the list at look {n}"
            );
        }
    }
}

const UNREADABLE_NOTICE: &str = "chat-unreadable-notice";

#[test]
fn the_user_is_told_about_chats_that_could_not_be_loaded() {
    let studio = Studio::new(&[&[say("One.")]]);
    let runtime_dir = studio.path("runtime");
    let look = |thread: &str, locale: &str, wait_for: &'static str| {
        studio
            .run(
                &runtime_dir,
                thread,
                locale,
                &[Do::WaitFor(wait_for), Do::Look],
            )
            .remove(0)
    };
    studio.seed_thread("thread-a", &finished_turn("Earlier.", "a1"));
    let healthy = look("thread-a", "en", "chat-step-card-a1");
    assert!(
        !healthy.has(UNREADABLE_NOTICE),
        "nothing is wrong with the chats"
    );

    let broken = b"{ \"schema_version\": 1, \"id\": \"thread-broken\", \"turns\": [";
    fs::write(studio.chat_file("thread-broken"), broken).expect("write broken chat");
    let notice = |tree: &Tree| tree.text_in(UNREADABLE_NOTICE).unwrap_or_default();
    let en = look("thread-a", "en", "chat-step-card-a1");
    let es = look("thread-a", "es", "chat-step-card-a1");
    for tree in [&en, &es] {
        assert!(tree.has("chat-thread-item-thread-a"));
        assert_eq!(tree.turn(0), ["#a1", "Earlier."]);
        assert!(!notice(tree).trim().is_empty(), "no visible notice");
    }
    assert_ne!(notice(&en), notice(&es), "the notice must be translated");

    // Also when there is no readable chat to list next to it.
    fs::remove_file(studio.chat_file("thread-a")).expect("remove readable chat");
    let alone = look("thread-new", "en", "chat-thread-empty");
    assert!(!notice(&alone).trim().is_empty(), "no visible notice");
    assert!(fs::read(studio.chat_file("thread-broken")).expect("read broken chat") == broken);
}
