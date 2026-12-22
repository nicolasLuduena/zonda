//! Ticket #197: with `--settle`, every headless capture of the real UI waits until `zondad` has
//! answered what earlier script steps asked for, whatever kind of request it was. The wait has a
//! limit, and a run that reaches it fails and says which requests were not answered.
//!
//! The UI talks to a real `zondad` through a [`Wire`] that can answer late, never, or with an error.
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Timeline, Track,
    TrackKind, TranscriptDocument, TranscriptWord, Transform2D, init_project_in_dir,
    save_project_dir, save_transcript_asset,
};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{DaemonConnection, DiscoveryRecord};

/// How much later than normal the daemon's answers arrive.
const DELAY: Duration = Duration::from_millis(400);
/// How long one capture waits before the run fails.
const LIMIT: Duration = Duration::from_secs(10);
/// How long anything else may take on a loaded machine.
const PATIENCE: Duration = Duration::from_secs(20);

const WORDS: [&str; 6] = ["Build", "fast", "studio", "cuts", "with", "Zonda"];
const SECRET_NAME: &str = "ACME_TOKEN";
const SECRET_VALUE: &str = "sk-do-not-print-me";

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

/// Called with the path of each HTTP request before it is passed on. It may block to delay the
/// answer; `false` answers with an error 500 instead.
type OnRequest = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Starts a wire to the daemon and returns the port the UI has to use.
fn start_wire(daemon_port: u16, on_request: OnRequest) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind wire");
    let port = listener.local_addr().expect("wire addr").port();
    let on_request = Arc::new(on_request);
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let on_request = Arc::clone(&on_request);
            std::thread::spawn(move || {
                // An error here is one side hanging up.
                let _ = pass_on(client, port, daemon_port, &on_request);
            });
        }
    });
    port
}

fn pass_on(
    mut client: TcpStream,
    wire_port: u16,
    daemon_port: u16,
    on_request: &OnRequest,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let mut head = String::from_utf8(head)
        .map_err(std::io::Error::other)?
        .replace(
            &format!("127.0.0.1:{wire_port}"),
            &format!("127.0.0.1:{daemon_port}"),
        );
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| {
            value.trim().parse().expect("content length")
        });
    let mut body = vec![0u8; length];
    client.read_exact(&mut body)?;

    let path = head.split(' ').nth(1).unwrap_or_default();
    let is_websocket = path.starts_with("/v1/ws");
    if !is_websocket {
        if !on_request(path) {
            let error = r#"{"error":"refused by the test"}"#;
            return write!(
                client,
                "HTTP/1.1 500 Internal Server Error\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{error}",
                error.len()
            );
        }
        head = head.replacen("\r\n", "\r\nconnection: close\r\n", 1);
    }

    let mut daemon = TcpStream::connect(("127.0.0.1", daemon_port))?;
    daemon.write_all(head.as_bytes())?;
    daemon.write_all(&body)?;
    if is_websocket {
        let (mut from_client, mut to_daemon) = (client.try_clone()?, daemon.try_clone()?);
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut from_client, &mut to_daemon);
            let _ = to_daemon.shutdown(Shutdown::Both);
        });
    }
    std::io::copy(&mut daemon, &mut client)?;
    client.shutdown(Shutdown::Both)
}

// ---------------------------------------------------------------------------------------------
// Studio: one temporary project with a transcript and two chats, its daemon and the UI.
// ---------------------------------------------------------------------------------------------

struct Studio {
    tmp: TempDir,
    zondad: PathBuf,
    daemon: Child,
    record: DiscoveryRecord,
    project_dir: PathBuf,
}

impl Studio {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path();
        let project_dir = create_project(&root.join("projects/settle"));
        for (id, step) in [("thread-a", "a1"), ("thread-b", "b1")] {
            seed_chat(&project_dir, id, step);
        }
        write_agent(&root.join("agent.sh"));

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
        Self {
            zondad,
            daemon,
            record,
            project_dir,
            tmp,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// The file that appears when the script of the run `name` reaches its look number `n`.
    fn look(&self, name: &str, n: usize) -> PathBuf {
        self.path(&format!("{name}.{n}.json"))
    }

    /// Runs the UI, with its requests going through `on_request`. It captures the element tree at
    /// each of the times `looks`, the last one being the end of the run.
    fn run(
        &self,
        name: &str,
        on_request: OnRequest,
        script: &Value,
        looks: &[&str],
        settle: &[&str],
    ) -> Output {
        let runtime_dir = self.path("ui-runtime");
        fs::create_dir_all(&runtime_dir).expect("ui runtime dir");
        fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).expect("chmod dir");
        let record = DiscoveryRecord {
            port: start_wire(self.record.port, on_request),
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

        let script_path = self.path(&format!("{name}-script.json"));
        fs::write(&script_path, script.to_string()).expect("write script");
        let (end, between) = looks.split_last().expect("at least one look");
        Command::new(env!("CARGO_BIN_EXE_zonda-ui"))
            .env("ZONDA_DAEMON_BIN", &self.zondad)
            .env("ZONDA_MOCK_ACP_BIN", self.path("agent.sh"))
            .arg("--script")
            .arg(&script_path)
            .arg("--tree")
            .arg(self.path(&format!("{name}.json")))
            .args(["--tree-at", &between.join(",")])
            .args(["--fps", "60", "--at", end])
            .args(settle)
            .args(["--", "--runtime-dir"])
            .arg(&runtime_dir)
            .arg("--config-dir")
            .arg(self.path("config"))
            .arg("--projects-dir")
            .arg(self.path("projects"))
            .arg("--project")
            .arg(&self.project_dir)
            .args(["--deliverable", "deliv-reel"])
            .args(["--layout", "chat-first", "--locale", "en"])
            .args(["--chat-profile", "mock", "--chat-thread", "thread-a"])
            .args(["--chat-prompt", "Go"])
            .output()
            .expect("run zonda-ui")
    }

    fn chat(&self, id: &str) -> Value {
        let file = self.project_dir.join(format!(".zonda/chats/{id}.json"));
        serde_json::from_str(&fs::read_to_string(file).expect("read chat")).expect("parse chat")
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        // The UI starts its own daemon if it cannot reach this one.
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.path("ui-runtime")).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

/// A Reel that is only a Caption track with the six [`WORDS`].
fn create_project(dir: &Path) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(dir, "Settle", "2026-12-22T00:00:00Z").expect("project");
    let millis = |ms: usize| Ticks::from_millis(ms as i64).expect("ticks");
    let words = WORDS.iter().enumerate().map(|(idx, word)| TranscriptWord {
        index: idx as u32,
        text: (*word).to_string(),
        start: millis(100 * idx),
        end: millis(100 * idx + 80),
        confidence_bps: None,
    });
    let transcript = TranscriptDocument {
        schema_version: 1,
        id: "tr-1".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: words.collect(),
    };
    let asset =
        save_transcript_asset(&dir, &transcript, Some("tr-1.json")).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset);

    let captions = Track {
        id: "track-captions".to_string(),
        name: "Captions".to_string(),
        kind: TrackKind::Caption,
        visible: true,
        clips: vec![Clip {
            id: "clip-captions".to_string(),
            name: "Captions".to_string(),
            media_id: "tr-1".to_string(),
            timeline_in: Ticks::ZERO,
            duration: transcript.duration(),
            source_in: Ticks::ZERO,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D::identity(),
        }],
    };
    let timeline = Timeline {
        width: 320,
        height: 240,
        frame_rate: FrameRate::FPS_30,
        duration: millis(1000),
        background: ColorRgba::from_u8(16, 18, 22, 255),
        tracks: vec![captions],
    };
    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed { timeline },
        },
    );
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&dir, &project).expect("save project");
    dir
}

/// A chat with one finished turn that has the one step `step`.
fn seed_chat(project_dir: &Path, id: &str, step: &str) {
    let chats = project_dir.join(".zonda/chats");
    fs::create_dir_all(&chats).expect("chats dir");
    let chat = json!({
        "schema_version": 1, "id": id, "project_dir": project_dir, "profile": "mock",
        "title": id, "created_at": "2026-12-22T10:00:00Z", "updated_at": "2026-12-22T10:00:00Z",
        "turns": [{
            "turn_id": "turn-1", "turn_index": 1, "prompt": "Earlier", "assistant_text": "Done.",
            "steps": [{ "tool_call_id": step, "title": "Earlier step", "status": "completed" }],
            "status": "completed", "stop_reason": "end_turn",
            "started_at": "2026-12-22T10:00:00Z", "completed_at": "2026-12-22T10:00:09Z"
        }]
    });
    fs::write(chats.join(format!("{id}.json")), chat.to_string()).expect("seed chat");
}

/// An agent that takes a prompt and never finishes the turn. It ends when the daemon does.
fn write_agent(program: &Path) {
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-197"}}\n' "$id" ;;
  esac
done
"#;
    fs::write(program, script).expect("write agent");
    fs::set_permissions(program, fs::Permissions::from_mode(0o755)).expect("chmod agent");
}

/// The elements Rune wrote for one capture, without those on their way out.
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
    fn text_in(&self, key: &str) -> String {
        let Some(root) = self.0.iter().find(|el| el["key"] == key) else {
            return String::new();
        };
        let root = root["path"].as_str().expect("path");
        let texts: Vec<&str> = self
            .0
            .iter()
            .filter(|el| {
                el["path"].as_str().is_some_and(|path| {
                    path.strip_prefix(root)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            })
            .filter_map(|el| el["text"].as_str())
            .collect();
        texts.join(" ")
    }

    /// The words of the transcript on screen.
    fn words(&self) -> Vec<&'static str> {
        let shown: Vec<String> = (0..WORDS.len())
            .map(|idx| self.text_in(&format!("transcript-word-{idx}")))
            .collect();
        shown
            .iter()
            .filter_map(|row| WORDS.into_iter().find(|word| row.contains(word)))
            .collect()
    }
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn tap(t: f64, key: &str) -> Value {
    json!({ "t": t, "type": "tap", "key": key, "hold": 0.02 })
}

fn type_text(t: f64, text: &str) -> Value {
    json!({ "t": t, "type": "type", "text": text, "every": 0.01 })
}

/// Opens the Providers drawer with its shortcut and saves the secret, in half a second.
fn save_secret(t: f64) -> Vec<Value> {
    vec![
        json!({ "t": t, "type": "key", "name": "k", "cmd": true, "shift": true }),
        tap(t + 0.05, "providers-secret-name-input"),
        type_text(t + 0.10, SECRET_NAME),
        tap(t + 0.23, "providers-secret-value-input"),
        type_text(t + 0.28, SECRET_VALUE),
        tap(t + 0.49, "btn-providers-secret-save"),
    ]
}

// ---------------------------------------------------------------------------------------------

/// Every capture comes 60 ms of virtual time after the last click before it, which on its own is
/// far too early for an answer that takes 400 ms.
#[test]
fn every_capture_shows_what_the_steps_before_it_asked_the_daemon_for() {
    let studio = Studio::new();
    let started = studio.look("late", 0);
    let on_request = move |path: &str| {
        // Starting up is not what this test is about, and would take seconds longer.
        if started.exists() {
            std::thread::sleep(DELAY);
        }
        path != "/v1/chats/start"
    };
    let mut script = vec![
        tap(0.10, "chat-tab-transcript"),
        tap(0.16, "transcript-word-1"),
        tap(0.22, "transcript-btn-extend-span"),
        tap(0.28, "transcript-word-2"),
        tap(0.34, "transcript-btn-cut"),
        // look 1
        tap(0.46, "transcript-btn-undo"),
        // look 2: two requests of different kinds are on their way at once
        json!({ "t": 0.58, "type": "key", "name": "z", "cmd": true, "shift": true }),
        tap(0.62, "chat-tab-chat"),
        tap(0.68, "chat-thread-item-thread-b"),
        // look 3: the wire refuses this one, which is an answer too
        tap(0.80, "chat-new-thread-btn"),
        // look 4
    ];
    script.extend(save_secret(0.92));
    script.extend([
        // look 5: the turn this starts never ends, but it is accepted
        tap(1.53, "btn-providers-drawer-close"),
        tap(1.65, "chat-send-btn"),
    ]);
    let out = studio.run(
        "late",
        Box::new(on_request),
        &Value::from(script),
        &["0.05", "0.40", "0.52", "0.74", "0.86", "1.47", "1.71"],
        &["--settle"],
    );
    assert!(
        out.status.success(),
        "zonda-ui failed:\n{}",
        stderr_of(&out)
    );
    let look = |n: usize| Tree::read(&studio.look("late", n));

    assert_eq!(
        look(1).words(),
        ["Build", "cuts", "with", "Zonda"],
        "Cut in the Transcript panel"
    );
    assert_eq!(look(2).words(), WORDS, "Undo in the Transcript panel");

    let both = look(3);
    assert!(
        both.text_in("active-revision-badge").contains("Rev 3"),
        "Redo while another request is on its way, got `{}`",
        both.text_in("active-revision-badge")
    );
    assert!(
        both.has("chat-step-card-b1") && !both.has("chat-step-card-a1"),
        "opening another chat"
    );

    let refused = look(4);
    assert!(
        refused.has("chat-error-banner") && refused.has("chat-step-card-b1"),
        "starting a chat, which is refused"
    );
    assert!(
        look(5).has("providers-secret-row-acme_token"),
        "saving a secret"
    );

    let sent = Tree::read(&studio.path("late.json"));
    assert!(sent.has("chat-cancel-btn"), "the turn must be running");
    let turns = &studio.chat("thread-b")["turns"];
    assert_eq!(
        (&turns[1]["prompt"], &turns[1]["status"]),
        (&json!("Go"), &json!("running")),
        "the daemon must have the prompt before the run ends"
    );
}

#[test]
fn a_run_whose_requests_stay_unanswered_fails_at_the_limit_and_names_them() {
    let studio = Studio::new();
    let mut script = vec![
        tap(0.10, "chat-tab-transcript"),
        tap(0.16, "transcript-btn-undo"),
    ];
    script.extend(save_secret(0.22));
    let script = Value::from(script);
    let run = |name: &str, settle: &[&str]| {
        // The answer comes only after the first capture. That is too late: the last capture being
        // complete does not make up for the first one.
        let captured = studio.look(name, 0);
        let on_request = move |path: &str| {
            while path == "/v1/projects/undo" && !captured.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        };
        let looks = ["0.77", "0.90"];
        studio.run(name, Box::new(on_request), &script, &looks, settle)
    };

    let unsettled = run("unsettled", &[]);
    let stderr = stderr_of(&unsettled);
    assert!(
        unsettled.status.success() && !stderr.contains("--settle"),
        "nothing waits without `--settle`:\n{stderr}"
    );

    let began = Instant::now();
    let settled = run("settled", &["--settle"]);
    let took = began.elapsed();
    let stderr = stderr_of(&settled);
    assert!(
        !settled.status.success(),
        "an incomplete capture must fail the run:\n{stderr}"
    );
    assert!(
        LIMIT <= took && took < LIMIT + PATIENCE,
        "the run took {took:?}, the limit is {LIMIT:?}"
    );
    assert!(stderr.contains("--settle"), "what gave up:\n{stderr}");
    assert!(stderr.contains("Undo"), "the unanswered Undo:\n{stderr}");
    assert!(
        stderr.to_lowercase().contains("secret"),
        "the unanswered request to save a secret:\n{stderr}"
    );
    for output in [&settled.stderr, &settled.stdout] {
        let output = String::from_utf8_lossy(output);
        for content in [SECRET_NAME, SECRET_VALUE] {
            assert!(!output.contains(content), "`{content}` leaked:\n{output}");
        }
    }
}
