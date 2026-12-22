//! Ticket #174: a turn cut short by a crash, a shutdown or a closed chat ends up finished on disk
//! with everything that was streamed, a read in the middle of a turn returns what was streamed so
//! far, and a chat file that cannot be read harms no other chat.
#![cfg(unix)]

mod chat_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use chat_support::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{ChatThread, ChatTurn, REDACTED_VALUE, TurnStatus};
use zondad::{ChatStartRequest, DaemonClient};

fn seeded_turn(index: u64, status: &str, text: &str, steps: Value) -> Value {
    let ended = status != "running";
    json!({
        "turn_id": format!("turn-{index}"), "turn_index": index, "prompt": format!("Prompt {index}"),
        "assistant_text": text, "thought_text": "Thinking.", "steps": steps, "status": status,
        "stop_reason": if ended { json!("end_turn") } else { Value::Null }, "error": null,
        "started_at": "2026-12-22T10:00:00Z",
        "completed_at": if ended { json!("2026-12-22T10:00:09Z") } else { Value::Null }
    })
}

fn seeded_thread(id: &str, turns: &[Value]) -> Vec<u8> {
    let mut raw = serde_json::to_vec_pretty(&json!({
        "schema_version": 1, "id": id, "project_dir": "/projects/recovery", "profile": "mock",
        "title": null, "created_at": "2026-12-22T10:00:00Z", "updated_at": "2026-12-22T10:01:00Z",
        "turns": turns
    }))
    .expect("serialize thread");
    raw.push(b'\n');
    raw
}

fn cut_off_steps() -> Value {
    json!([
        {
            "tool_call_id": "done", "title": "Read", "kind": "read", "status": "completed",
            "raw_input": { "path": "docs" }, "raw_output": { "ok": true }, "text_offset": 0
        },
        {
            "tool_call_id": "open", "title": "Render", "kind": "execute", "status": "in_progress",
            "raw_input": null, "raw_output": null, "text_offset": 10
        }
    ])
}

const CUT_OFF_TEXT: &str = "Leído ✓. Rendering now";

/// `crashed` lost its daemon twice: in its second turn, after which another prompt went through,
/// and again in its last one.
fn crashed_thread(id: &str) -> Vec<u8> {
    seeded_thread(
        id,
        &[
            seeded_turn(1, "completed", "All good.", json!([])),
            seeded_turn(2, "running", CUT_OFF_TEXT, cut_off_steps()),
            seeded_turn(3, "cancelled", "Stopped by hand.", json!([])),
            seeded_turn(4, "running", CUT_OFF_TEXT, cut_off_steps()),
        ],
    )
}

fn assert_crash_reconciled(thread: &ChatThread, seeded: &[u8]) {
    let before: ChatThread = serde_json::from_slice(seeded).expect("parse seeded thread");
    assert!(thread.turns.len() >= before.turns.len());
    for (now, then) in thread.turns.iter().zip(&before.turns) {
        if then.status != TurnStatus::Running {
            assert_eq!(now, then, "a turn that had ended must stay as it was");
            continue;
        }
        assert_interrupted(now);
        assert_eq!(now.prompt, then.prompt);
        assert_eq!(now.assistant_text, CUT_OFF_TEXT);
        assert_eq!(now.thought_text, then.thought_text);
        assert_eq!(shown(now), ["#done", "Leído ✓", "#open", ". Rendering now"]);
        assert_eq!(now.steps[0], then.steps[0]);
        assert_eq!(now.steps[1].title, "Render");
    }
}

#[tokio::test]
async fn turns_a_crash_left_running_are_ended_when_the_chat_is_read() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let crashed = crashed_thread("crashed");
    let quiet = seeded_thread(
        "quiet",
        &[seeded_turn(1, "completed", "Nothing to fix.", json!([]))],
    );
    chats.write_file("crashed", &crashed);
    chats.write_file("quiet", &quiet);

    let read = chats.get("crashed").await;
    assert_crash_reconciled(&read, &crashed);
    assert_eq!(
        chats.saved("crashed"),
        read,
        "the end of the turn must be saved, not only shown"
    );
    let settled = fs::read(chats.file("crashed")).expect("read chat file");
    assert_eq!(chats.get("crashed").await, read);
    assert!(
        fs::read(chats.file("crashed")).expect("read chat file") == settled,
        "a chat that is already in order is not written again"
    );

    chats.get("quiet").await;
    assert!(fs::read(chats.file("quiet")).expect("read chat file") == quiet);

    let next = chats
        .run_turn("crashed", studio.agent_dir("next"), "Back to work.")
        .await;
    assert_eq!(next.turn_index, 5);
    assert_crash_reconciled(&chats.saved("crashed"), &crashed);
    studio.stop().await;
}

/// A prompt or a cancel may reach the chat before anybody reads it.
#[tokio::test]
async fn turns_a_crash_left_running_are_ended_whatever_reaches_the_chat_first() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let prompted = crashed_thread("prompted");
    chats.write_file("prompted", &prompted);
    let agent = ScriptedAgent::held_open(studio.agent_dir("held"), &[vec![say("One."), call("a")]]);
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("prompted", &agent).await;
    events.until_step(&turn_id, "a").await;

    // Only the turn that really runs is shown as running.
    let live = chats.get("prompted").await;
    assert_crash_reconciled(&live, &prompted);
    assert_eq!(turn(&live, &turn_id).status, TurnStatus::Running);
    agent.open_gate(2);
    events.until_end(&turn_id).await;
    let done = chats.saved("prompted");
    assert_crash_reconciled(&done, &prompted);
    assert_eq!(turn(&done, &turn_id).status, TurnStatus::Completed);
    assert_eq!(done.turns.len(), 5);

    let cancelled = crashed_thread("cancelled");
    chats.write_file("cancelled", &cancelled);
    let answer = chats
        .client
        .cancel_chat_turn(&chats.project_dir, "cancelled")
        .await
        .expect("cancel a chat without a running turn");
    assert!(!answer.cancelled, "there was nothing to cancel");
    assert_crash_reconciled(&chats.get("cancelled").await, &cancelled);
    studio.stop().await;
}

/// The real `zondad` binary, killed with SIGKILL when dropped.
struct DaemonProcess(Child);

impl DaemonProcess {
    async fn spawn(root: &Path) -> (Self, DaemonClient) {
        let mut process = Self(
            Command::new(env!("CARGO_BIN_EXE_zondad"))
                .env("ZONDA_RUNTIME_DIR", root.join("rt"))
                .env("ZONDA_CONFIG_DIR", root.join("cfg"))
                .env("ZONDA_PROJECTS_DIR", root.join("projects"))
                .env("ZONDA_DAEMON_BIND", "127.0.0.1:0")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .expect("spawn zondad"),
        );
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(client) = DaemonClient::connect_existing(&root.join("rt")).await
                && client.discovery().pid == process.0.id()
            {
                return (process, client);
            }
            let exited = process.0.try_wait().expect("poll zondad");
            assert!(exited.is_none(), "zondad exited: {exited:?}");
            assert!(Instant::now() < deadline, "zondad did not come up");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

#[tokio::test]
async fn killing_the_daemon_loses_no_text_or_step_that_was_saved() {
    let tmp = TempDir::new().expect("tempdir");
    let (mut daemon, client) = DaemonProcess::spawn(tmp.path()).await;
    let project = client
        .new_project("Crash", Some(&tmp.path().join("project")), None, None)
        .await
        .expect("create project");
    let mut chats = Chats {
        client,
        project_dir: PathBuf::from(project.project_dir),
    };
    let agent = ScriptedAgent::held_open(
        tmp.path().join("agent"),
        &[vec![
            say("Primero «reviso» "),
            say("el proyecto ✓."),
            call("a"),
            update("a"),
            say(" Then I render."),
            call("b"),
        ]],
    );
    chats.start("crash", &agent).await;
    let turn_id = chats.prompt("crash", &agent).await;
    let streamed = [
        "Primero «reviso» el proyecto ✓.",
        "#a",
        " Then I render.",
        "#b",
    ];
    // The file may lag behind the stream, but not until the turn is over.
    chats
        .saved_until("crash", "the streamed text and steps", |thread| {
            shown(turn(thread, &turn_id)) == streamed
        })
        .await;
    daemon.kill();

    let (_daemon, client) = DaemonProcess::spawn(tmp.path()).await;
    chats.client = client;
    chats
        .client
        .open_project(&chats.project_dir, None)
        .await
        .expect("reopen project");
    let thread = chats.get("crash").await;
    let cut_off = turn(&thread, &turn_id).clone();
    assert_interrupted(&cut_off);
    assert_eq!(cut_off.prompt, "Go");
    assert_eq!(shown(&cut_off), streamed);
    assert_eq!(cut_off.steps[0].raw_output, Some(json!({ "ok": true })));
    assert_eq!(chats.saved("crash"), thread);

    chats
        .run_turn("crash", tmp.path().join("next"), "Back again.")
        .await;
    assert_eq!(*turn(&chats.saved("crash"), &turn_id), cut_off);
}

/// The agent never notices the cancel, its closed stdin or a SIGTERM.
#[tokio::test]
async fn closing_a_chat_or_the_daemon_during_a_turn_saves_it_ended_with_its_text() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let mut events = chats.listen().await;
    for thread_id in ["closed", "shut-down"] {
        let agent = ScriptedAgent::held_open(
            studio.agent_dir(thread_id),
            &[vec![say("One."), call("a"), say("Two.")]],
        );
        chats.start(thread_id, &agent).await;
        let turn_id = chats.prompt(thread_id, &agent).await;
        events
            .until(&turn_id, |event| {
                matches!(event, zonda_acp::AgentEvent::MessageChunk { text } if text == "Two.")
            })
            .await;
        if thread_id == "closed" {
            let answer = chats
                .client
                .close_chat_thread(&chats.project_dir, thread_id)
                .await
                .expect("close chat");
            assert!(answer.closed);
        }
    }

    let assert_kept = |thread: &ChatThread| {
        assert_interrupted(&thread.turns[0]);
        assert_eq!(shown(&thread.turns[0]), ["One.", "#a", "Two."]);
    };
    assert_kept(&chats.saved("closed"));
    let studio = studio.restart().await;
    let chats = &studio.chats;
    assert_kept(&chats.saved("shut-down"));
    for thread_id in ["closed", "shut-down"] {
        let read = chats.get(thread_id).await;
        assert_eq!(read, chats.saved(thread_id));
        assert_kept(&read);
    }
    chats
        .run_turn("shut-down", studio.agent_dir("next"), "Back again.")
        .await;
    studio.stop().await;
}

/// One big step makes every update to it slow to handle, so more of them are waiting than the
/// daemon can get through in the time it gives a turn to stop, and it has to abort the turn.
#[tokio::test]
async fn a_turn_aborted_because_it_would_not_stop_is_saved_ended_with_its_text() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let big = json!({
        "sessionUpdate": "tool_call", "toolCallId": "big", "title": "Big step",
        "status": "in_progress", "rawInput": vec![0u8; 120_000]
    });
    let mut updates = vec![say("Working on it."), big];
    updates.extend((0..2_000).map(|n| {
        json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "big", "title": format!("Big {n}")
        })
    }));
    let agent = ScriptedAgent::held_open(studio.agent_dir("slow"), &[updates]);
    chats.start("slow", &agent).await;
    let turn_id = chats.prompt("slow", &agent).await;
    // While the daemon works through the updates, the event of the step can be held up for long.
    chats
        .get_until("slow", "the big step", |thread| {
            !turn(thread, &turn_id).steps.is_empty()
        })
        .await;
    chats
        .client
        .close_chat_thread(&chats.project_dir, "slow")
        .await
        .expect("close chat");

    let saved = chats.saved("slow");
    let cut_off = turn(&saved, &turn_id);
    assert_interrupted(cut_off);
    assert_eq!(cut_off.assistant_text, "Working on it.");
    assert_eq!(cut_off.steps.len(), 1);
    chats
        .run_turn("slow", studio.agent_dir("next"), "Free again.")
        .await;
    studio.stop().await;
}

/// The client reads the chat while the agent waits, then hears only what comes after.
#[tokio::test]
async fn a_client_that_joins_a_running_turn_misses_and_repeats_nothing() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let other = seeded_thread(
        "other",
        &[seeded_turn(1, "completed", "Something else.", json!([]))],
    );
    chats.write_file("other", &other);
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("joined"),
        &[
            vec![
                think("Let me see. "),
                say("Primero «reviso» "),
                say("todo ✓."),
                call("a"),
                call("b"),
                update("a"),
                say(" Then"),
            ],
            vec![say(" this."), call("c"), update("b"), say(" Done.")],
        ],
    );
    chats.start("joined", &agent).await;
    let mut first = chats.listen().await;
    let turn_id = chats.prompt("joined", &agent).await;
    first
        .until(&turn_id, |event| {
            matches!(event, zonda_acp::AgentEvent::MessageChunk { text } if text == " Then")
        })
        .await;

    let so_far = ["Primero «reviso» todo ✓.", "#a", "#b", " Then"];
    let joined = chats
        .get_until("joined", "what was streamed so far", |thread| {
            shown(turn(thread, &turn_id)) == so_far
        })
        .await;
    let live = turn(&joined, &turn_id);
    assert_eq!(live.status, TurnStatus::Running);
    assert_eq!(live.prompt, "Go");
    assert_eq!(live.thought_text.as_deref(), Some("Let me see. "));
    assert_eq!(live.completed_at, None);
    assert_eq!(live.steps[0].raw_output, Some(json!({ "ok": true })));

    // Looking at another chat does not disturb the running one.
    assert_eq!(chats.get("other").await.turns.len(), 1);
    assert_eq!(shown(turn(&chats.get("joined").await, &turn_id)), so_far);

    let mut second = chats.listen().await;
    agent.open_gate(2);
    agent.open_gate(3);
    let rest = second.until_end(&turn_id).await;
    let whole = [
        "Primero «reviso» todo ✓.",
        "#a",
        "#b",
        " Then this.",
        "#c",
        " Done.",
    ];
    assert_eq!(follow(shown(live), &rest), whole);
    let done = chats.get("joined").await;
    assert_eq!(turn(&done, &turn_id).status, TurnStatus::Completed);
    assert_eq!(shown(turn(&done, &turn_id)), whole);
    assert_eq!(chats.saved("joined"), done);
    studio.stop().await;
}

#[tokio::test]
async fn neither_a_read_nor_the_file_shows_a_configured_secret_during_a_turn() {
    let secret = "zonda-test-174-secret-0123456789";
    let (head, tail) = secret.split_at(15);
    let studio = Studio::start().await;
    studio.register_secrets(&[secret]).await;
    let chats = &studio.chats;
    let mut step = call("a");
    step["title"] = json!(format!("curl {secret}"));
    step["rawInput"] = json!({ "header": secret });
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("secrets"),
        &[vec![
            think(&format!("The key is {secret}")),
            say(&format!("Using {secret} now.")),
            step,
            say(&format!("Again {head}")),
            say(&format!("{tail} ✓.")),
            call("b"),
        ]],
    );
    chats.start("secrets", &agent).await;
    let turn_id = chats.prompt("secrets", &agent).await;

    let expected = [
        format!("Using {REDACTED_VALUE} now."),
        "#a".to_string(),
        format!("Again {REDACTED_VALUE} ✓."),
        "#b".to_string(),
    ];
    let is_shown = |thread: &ChatThread| {
        let raw = serde_json::to_string(thread).expect("serialize thread");
        assert!(!raw.contains(secret), "leaked: {raw}");
        shown(turn(thread, &turn_id)) == expected
    };
    let live = chats
        .get_until("secrets", "the redacted turn", is_shown)
        .await;
    let live = turn(&live, &turn_id);
    assert_eq!(live.status, TurnStatus::Running);
    assert_eq!(live.steps[0].title, format!("curl {REDACTED_VALUE}"));
    chats
        .saved_until("secrets", "the redacted turn", is_shown)
        .await;

    let mut events = chats.listen().await;
    agent.open_gate(2);
    events.until_end(&turn_id).await;
    let done = chats.get("secrets").await;
    assert!(is_shown(&done));
    assert_eq!(turn(&done, &turn_id).steps, live.steps);
    studio.stop().await;
}

/// Progress that is still being saved, or that the agent sends too late, must not reopen a turn.
#[tokio::test]
async fn nothing_changes_a_turn_after_it_ended() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::finishing(
        studio.agent_dir("late"),
        &[vec![say("One."), call("a"), update("a"), say("Two.")]],
    );
    agent.send_after_the_end(&[say(" Too late."), call("z"), update("a")]);
    chats.start("late", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("late", &agent).await;
    events.until_end(&turn_id).await;

    let done = chats.get("late").await;
    assert_eq!(turn(&done, &turn_id).status, TurnStatus::Completed);
    assert_eq!(shown(turn(&done, &turn_id)), ["One.", "#a", "Two."]);
    let watch_until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < watch_until {
        assert_eq!(chats.saved("late"), done);
        assert_eq!(chats.get("late").await, done);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let next = chats
        .run_turn("late", studio.agent_dir("next"), "Next.")
        .await;
    assert_eq!(chats.saved("late").turns, [done.turns[0].clone(), next]);
    studio.stop().await;
}

/// Saving progress must not mean writing a long chat again for every few words.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_long_chat_is_not_written_again_for_every_chunk() {
    const CHUNKS: usize = 300;
    let written = |pid: u32| -> u64 {
        fs::read_to_string(format!("/proc/{pid}/io"))
            .expect("read process io")
            .lines()
            .find_map(|line| line.strip_prefix("wchar: "))
            .and_then(|n| n.parse().ok())
            .expect("wchar")
    };

    let tmp = TempDir::new().expect("tempdir");
    let (daemon, client) = DaemonProcess::spawn(tmp.path()).await;
    let project = client
        .new_project("Long", Some(&tmp.path().join("project")), None, None)
        .await
        .expect("create project");
    let chats = Chats {
        client,
        project_dir: PathBuf::from(project.project_dir),
    };
    let history: Vec<Value> = (1..=20)
        .map(|n| seeded_turn(n, "completed", &"Long answer. ".repeat(8_000), json!([])))
        .collect();
    let long = seeded_thread("long", &history);
    chats.write_file("long", &long);
    let chunks: Vec<Value> = (0..CHUNKS).map(|n| say(&format!("w{n} "))).collect();
    let agent = ScriptedAgent::trickling(tmp.path().join("agent"), &chunks);

    let mut events = chats.listen().await;
    let before = written(daemon.0.id());
    let turn_id = chats.prompt("long", &agent).await;
    let streamed = events.until_end(&turn_id).await;
    let written = written(daemon.0.id()) - before;

    let per_chunk = long.len() as u64 * CHUNKS as u64;
    assert!(
        written < per_chunk / 4,
        "{CHUNKS} chunks wrote {written} bytes for a chat of {} bytes",
        long.len()
    );
    let done = chats.saved("long");
    assert_eq!(
        shown(turn(&done, &turn_id)),
        follow(Vec::new(), &streamed),
        "saving less often must not lose the end of the answer"
    );
    assert_eq!(done.turns.len(), history.len() + 1);
    let kept: Vec<ChatTurn> = serde_json::from_value(Value::from(history)).expect("history");
    assert_eq!(done.turns[..kept.len()], kept);
}

#[tokio::test]
async fn unreadable_chat_files_harm_no_other_chat_and_are_never_changed() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let good = seeded_thread(
        "good",
        &[seeded_turn(1, "completed", "Still here.", json!([]))],
    );
    let crashed = crashed_thread("crashed");
    chats.write_file("good", &good);
    chats.write_file("crashed", &crashed);
    let newer = String::from_utf8(seeded_thread(
        "newer",
        &[seeded_turn(1, "running", "From the future.", json!([]))],
    ))
    .expect("utf8")
    .replace("\"schema_version\": 1", "\"schema_version\": 2");
    let mut oversized = seeded_thread("oversized", &[]);
    oversized.resize(zonda_acp::DEFAULT_MAX_CHAT_FILE_BYTES + 1, b' ');
    let bad: [(&str, Vec<u8>); 4] = [
        ("malformed", crashed_thread("malformed")[..200].to_vec()),
        ("wrong-id", crashed_thread("someone-else")),
        ("newer", newer.into_bytes()),
        ("oversized", oversized),
    ];
    for (id, bytes) in &bad {
        chats.write_file(id, bytes);
    }
    let list = async || {
        let mut ids: Vec<String> = chats
            .client
            .list_chat_threads(&chats.project_dir)
            .await
            .expect("unreadable files must not fail the listing")
            .threads
            .into_iter()
            .map(|summary| summary.id)
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(list().await, ["crashed", "good"]);

    let agent = ScriptedAgent::finishing(studio.agent_dir("any"), &[vec![say("Hello.")]]);
    for (id, _) in &bad {
        let dir = &chats.project_dir;
        assert!(chats.client.get_chat_thread(dir, id).await.is_err());
        assert!(chats.client.cancel_chat_turn(dir, id).await.is_err());
        let prompt = chats.prompt_request(id, &agent);
        assert!(chats.client.send_chat_prompt(&prompt).await.is_err());
        let start = ChatStartRequest {
            project_dir: dir.to_string_lossy().into_owned(),
            profile: zonda_acp::AgentProfileKind::Mock,
            thread_id: Some((*id).to_string()),
            title: None,
            program: prompt.program,
            args: None,
        };
        assert!(chats.client.start_chat_thread(&start).await.is_err());
        let _ = chats.client.close_chat_thread(dir, id).await;
    }
    assert_eq!(list().await, ["crashed", "good"]);
    assert_crash_reconciled(&chats.get("crashed").await, &crashed);
    chats
        .run_turn("good", studio.agent_dir("good"), "Next.")
        .await;

    let studio = studio.restart().await;
    for (id, bytes) in &bad {
        let now = fs::read(studio.chats.file(id)).expect("read chat file");
        assert!(now == *bytes, "`{id}` changed on disk");
    }
    studio.stop().await;
}
