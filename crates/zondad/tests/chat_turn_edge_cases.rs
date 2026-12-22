//! Running chat turns when the chat file cannot be written, when the chat is closed, and while the
//! agent is still starting.
#![cfg(unix)]

mod chat_support;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use zonda_acp::{AgentEvent, ChatThread, TurnStatus};
use zondad::ChatAttachmentInput;

use chat_support::{PATIENCE, ScriptedAgent, Studio, assert_interrupted, call, say, shown, turn};

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).expect("chmod");
}

/// Makes the agent in `dir` answer nothing until [`let_start`]. Leaves `dir/started` behind once
/// it was launched.
fn hold_start(dir: &Path) {
    let program = dir.join("agent.sh");
    fs::rename(&program, dir.join("real.sh")).expect("move agent");
    let dir_text = dir.to_string_lossy();
    let script = format!(
        "#!/bin/sh\ntrap '' TERM\n: > '{dir_text}/started'\ntries=0\n\
         while [ ! -f '{dir_text}/start' ]; do\n  tries=$((tries + 1))\n  \
         if [ ! -d '{dir_text}' ] || [ \"$tries\" -gt 1200 ]; then exit 0; fi\n  sleep 0.05\ndone\n\
         exec /bin/sh '{dir_text}/real.sh'\n"
    );
    fs::write(&program, script).expect("write slow agent");
    set_mode(&program, 0o755);
}

fn let_start(dir: &Path) {
    fs::write(dir.join("start"), "").expect("let agent start");
}

async fn wait_for_file(path: PathBuf) {
    let appeared = async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(PATIENCE, appeared)
        .await
        .unwrap_or_else(|_| panic!("{} never appeared", path.display()));
}

#[tokio::test]
async fn a_turn_that_could_not_be_saved_is_still_read_whole_and_saved_later() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("unsaved"),
        &[vec![say("One."), call("a"), say("Two."), call("b")]],
    );
    chats.start("unsaved", &agent).await;
    let mut events = chats.listen().await;
    let file = chats.file("unsaved");
    let folder = file.parent().expect("chats folder");
    let turn_id = chats.prompt("unsaved", &agent).await;
    set_mode(folder, 0o555);
    events.until_step(&turn_id, "b").await;
    agent.open_gate(2);
    let seen = events.until_end(&turn_id).await;
    let (_, end) = seen.last().expect("end");
    assert!(matches!(end, AgentEvent::TurnFailed { .. }), "{end:?}");

    let whole = ["One.", "#a", "Two.", "#b"];
    for _ in 0..2 {
        let read = chats.get("unsaved").await;
        let unsaved = turn(&read, &turn_id);
        assert_eq!(shown(unsaved), whole);
        assert_eq!(unsaved.status, TurnStatus::Failed);
        let error = unsaved.error.as_deref().unwrap_or_default();
        assert!(error.contains("failed to persist"), "{error}");
    }

    set_mode(folder, 0o755);
    let read = chats.get("unsaved").await;
    assert_eq!(turn(&read, &turn_id).status, TurnStatus::Completed);
    assert_eq!(shown(turn(&read, &turn_id)), whole);
    assert_eq!(chats.saved("unsaved"), read);
    chats
        .run_turn("unsaved", studio.agent_dir("next"), "And on.")
        .await;
    assert_eq!(shown(turn(&chats.saved("unsaved"), &turn_id)), whole);
    studio.stop().await;
}

/// Stopping this agent takes seconds. Until then the turn is running for whoever reads the chat.
#[tokio::test]
async fn reading_a_chat_while_it_is_closed_does_not_end_its_turn_early() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent =
        ScriptedAgent::held_open(studio.agent_dir("closing"), &[vec![say("One."), call("a")]]);
    chats.start("closing", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("closing", &agent).await;
    events.until_step(&turn_id, "a").await;

    let mut close = Box::pin(
        chats
            .client
            .close_chat_thread(&chats.project_dir, "closing"),
    );
    let mut reads_while_running = 0;
    loop {
        tokio::select! {
            closed = &mut close => {
                assert!(closed.expect("close").closed);
                break;
            }
            read = chats.get("closing") => {
                let read = turn(&read, &turn_id);
                assert_eq!(shown(read), ["One.", "#a"]);
                let error = read.error.as_deref().unwrap_or_default();
                assert!(!error.contains("Zonda stopped"), "{error}");
                if read.status == TurnStatus::Running {
                    reads_while_running += 1;
                }
            }
        }
    }
    drop(close);
    assert!(reads_while_running > 0, "no read came before the end");
    assert_interrupted(&chats.saved("closing").turns[0]);
    chats
        .run_turn("closing", studio.agent_dir("next"), "Open again.")
        .await;
    studio.stop().await;
}

#[tokio::test]
async fn a_client_that_hangs_up_while_the_agent_starts_leaves_no_running_turn() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let dir = studio.agent_dir("slow");
    let agent = ScriptedAgent::held_open(dir.clone(), &[vec![say("Never.")]]);
    hold_start(&dir);
    chats.start("slow", &agent).await;
    {
        let prompt = chats.prompt("slow", &agent);
        tokio::select! {
            turn_id = prompt => panic!("the agent never started, but `{turn_id}` runs"),
            () = wait_for_file(dir.join("started")) => {}
        }
    }
    let is_ended = |thread: &ChatThread| {
        thread
            .turns
            .iter()
            .all(|turn| turn.status != TurnStatus::Running)
    };
    let read = chats.get_until("slow", "the turn's end", is_ended).await;
    read.turns.iter().for_each(assert_interrupted);
    chats
        .run_turn("slow", studio.agent_dir("next"), "Free again.")
        .await;
    studio.stop().await;
}

#[tokio::test]
async fn a_chat_closed_while_its_agent_starts_starts_no_turn() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let dir = studio.agent_dir("slow");
    let agent = ScriptedAgent::held_open(dir.clone(), &[vec![say("Never.")]]);
    hold_start(&dir);
    chats.start("slow", &agent).await;
    let request = chats.prompt_request("slow", &agent);
    let prompt = chats.client.send_chat_prompt(&request);
    let close = async {
        wait_for_file(dir.join("started")).await;
        let answer = chats
            .client
            .close_chat_thread(&chats.project_dir, "slow")
            .await;
        let_start(&dir);
        answer.expect("close chat")
    };
    let (prompted, closed) = tokio::join!(prompt, close);
    assert!(closed.closed);
    assert!(prompted.is_err(), "{prompted:?}");

    let read = chats.get("slow").await;
    assert_eq!(read.turns.len(), 1);
    assert_interrupted(&read.turns[0]);
    chats
        .run_turn("slow", studio.agent_dir("next"), "Free again.")
        .await;
    studio.stop().await;
}

/// The rest of a secret can be a long time coming, and the daemon may die before it does.
#[tokio::test]
async fn the_start_of_a_secret_is_not_saved_before_the_rest_arrives() {
    let secret = "zonda-test-174-partial-0123456789";
    let (head, tail) = secret.split_at(20);
    let studio = Studio::start().await;
    studio.register_secrets(&[secret]).await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("partial"),
        &[
            vec![say(&format!("The key is {head}")), call("a")],
            vec![say(tail), say(" ✓.")],
        ],
    );
    chats.start("partial", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("partial", &agent).await;
    let saved = chats
        .saved_until("partial", "the first part", |thread| {
            !turn(thread, &turn_id).steps.is_empty()
        })
        .await;
    assert_eq!(shown(turn(&saved, &turn_id)), ["The key is ", "#a"]);

    agent.open_gate(2);
    agent.open_gate(3);
    events.until_end(&turn_id).await;
    let saved = chats.saved("partial");
    let text = &turn(&saved, &turn_id).assistant_text;
    assert_eq!(text, "The key is [REDACTED] ✓.");
    studio.stop().await;
}

#[tokio::test]
async fn attachments_are_saved_while_the_agent_still_thinks() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(studio.agent_dir("silent"), &[vec![]]);
    chats.start("silent", &agent).await;
    let notes = chats.project_dir.join("notes.md");
    fs::write(&notes, "# Notes\n").expect("write notes");
    let mut request = chats.prompt_request("silent", &agent);
    request.attachments = vec![ChatAttachmentInput::LocalFile {
        path: notes.to_string_lossy().into_owned(),
    }];
    chats
        .client
        .send_chat_prompt(&request)
        .await
        .expect("send prompt");
    let saved = chats
        .saved_until("silent", "the attachment", |thread| {
            !thread.turns[0].attachments.is_empty()
        })
        .await;
    assert_eq!(saved.turns[0].status, TurnStatus::Running);
    assert_eq!(saved.turns[0].attachments[0].name, "notes.md");
    studio.stop().await;
}

/// Each line of a step is indented further in the chat file than on its own. If the daemon does
/// not count that, a turn passes its budget and then does not fit when it ends.
#[tokio::test]
async fn a_turn_that_fills_the_chat_file_keeps_its_text() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let mut updates = vec![say("Kept.")];
    updates.extend((0..12).map(|n| {
        json!({
            "sessionUpdate": "tool_call", "toolCallId": format!("s{n}"), "title": "Step",
            "status": "completed", "rawInput": vec![0u8; 30_000]
        })
    }));
    let agent = ScriptedAgent::finishing(studio.agent_dir("full"), &[updates]);
    chats.start("full", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("full", &agent).await;
    events.until_end(&turn_id).await;
    let saved = chats.saved("full");
    let full = turn(&saved, &turn_id);
    assert_eq!(full.assistant_text, "Kept.");
    assert!(full.steps.len() > 1);
    let error = full.error.as_deref().unwrap_or_default();
    assert!(error.contains("budget"), "{error}");
    studio.stop().await;
}
