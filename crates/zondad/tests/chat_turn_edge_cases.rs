//! Running chat turns when the chat file cannot be written, when the chat is closed, and while the
//! agent is still starting.
#![cfg(unix)]

mod chat_support;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zonda_acp::{AgentEvent, ChatThread, FallbackPermissionPolicy, TurnStatus};
use zondad::{ChatAttachmentInput, ChatPromptRequest, ChatSetConfigRequest};

use chat_support::{
    Chats, PATIENCE, ScriptedAgent, Studio, assert_interrupted, call, say, shown, turn,
};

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

/// Replaces `from` in the script of the agent in `dir`.
fn adapt(dir: &Path, from: &str, to: &str) {
    let program = dir.join("agent.sh");
    let script = fs::read_to_string(&program).expect("read agent");
    assert!(script.contains(from), "the agent has no `{from}`");
    fs::write(&program, script.replace(from, to)).expect("write agent");
}

/// Makes the agent in `dir` take HTTP tool servers and keep all it is sent in `dir/received`.
fn log_tools(dir: &Path) {
    adapt(
        dir,
        r#""agentCapabilities":{}"#,
        r#""agentCapabilities":{"mcpCapabilities":{"http":true}}"#,
    );
    adapt(
        dir,
        "  id=${line#",
        "  printf '%s\\n' \"$line\" >> \"$dir/received\"\n  id=${line#",
    );
}

/// Zonda's own tool server as one agent was told to reach it.
struct Tools {
    address: String,
    token: String,
}

impl Tools {
    /// Waits until the agent in `dir` was given its tools.
    async fn given_to(dir: &Path) -> Self {
        let file = dir.join("received");
        let given = async {
            loop {
                let received = fs::read_to_string(&file).unwrap_or_default();
                let after = |start: &str| {
                    let (_, rest) = received.split_once(start)?;
                    let end = rest.find(['"', '/'])?;
                    rest.get(..end).map(str::to_string)
                };
                if let (Some(address), Some(token)) = (after("http://"), after("Bearer ")) {
                    return Self { address, token };
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(PATIENCE, given)
            .await
            .expect("the agent was never given Zonda's tools")
    }

    /// Whether Zonda still lets the agent in.
    async fn answer(&self) -> bool {
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let request = format!(
            "POST /v1/mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            self.token,
            body.len()
        );
        let mut stream = tokio::net::TcpStream::connect(&self.address)
            .await
            .expect("connect to zondad");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("ask for the tools");
        let mut answer = String::new();
        stream
            .read_to_string(&mut answer)
            .await
            .expect("read the answer");
        match answer.split_whitespace().nth(1) {
            Some("200") => true,
            Some("401") => false,
            _ => panic!("unexpected answer: {answer}"),
        }
    }
}

/// Sends `request` until the daemon takes it.
async fn prompt_until_taken(chats: &Chats, request: &ChatPromptRequest) -> String {
    let taken = async {
        loop {
            match chats.client.send_chat_prompt(request).await {
                Ok(started) => return started.turn_id,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    };
    tokio::time::timeout(PATIENCE, taken)
        .await
        .expect("the chat never took a prompt again")
}

/// Waits until the chat, which has a running turn, is being closed.
async fn close_has_begun(chats: &Chats, thread_id: &str, agent: &ScriptedAgent) {
    let request = chats.prompt_request(thread_id, agent);
    loop {
        let refused = chats.client.send_chat_prompt(&request).await;
        let reason = refused.expect_err("the chat is busy").to_string();
        if !reason.contains("in progress") {
            return;
        }
    }
}

fn has_ended(thread: &ChatThread) -> bool {
    thread
        .turns
        .iter()
        .all(|turn| turn.status != TurnStatus::Running)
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
    let read = chats.get_until("slow", "the turn's end", has_ended).await;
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

/// Stopping this agent takes seconds, and the client is gone by then.
#[tokio::test]
async fn a_chat_is_closed_even_if_the_client_hangs_up_meanwhile() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent =
        ScriptedAgent::held_open(studio.agent_dir("closing"), &[vec![say("One."), call("a")]]);
    chats.start("closing", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("closing", &agent).await;
    events.until_step(&turn_id, "a").await;

    tokio::select! {
        closed = chats.client.close_chat_thread(&chats.project_dir, "closing") => {
            panic!("closed before the client could hang up: {closed:?}");
        }
        () = close_has_begun(chats, "closing", &agent) => {}
    }

    let read = chats.get_until("closing", "the turn's end", has_ended).await;
    assert_interrupted(turn(&read, &turn_id));
    assert_eq!(shown(turn(&read, &turn_id)), ["One.", "#a"]);
    let next = ScriptedAgent::finishing(studio.agent_dir("next"), &[vec![say("Open again.")]]);
    let request = chats.prompt_request("closing", &next);
    let turn_id = prompt_until_taken(chats, &request).await;
    events.until_end(&turn_id).await;
    let read = chats.get("closing").await;
    assert_eq!(shown(turn(&read, &turn_id)), ["Open again."]);
    studio.stop().await;
}

/// The client that hung up may come back and close the chat again.
#[tokio::test]
async fn closing_a_chat_that_is_being_closed_waits_until_its_agent_is_gone() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let dir = studio.agent_dir("closing");
    let agent = ScriptedAgent::held_open(dir.clone(), &[vec![call("a")]]);
    adapt(
        &dir,
        "trap '' TERM",
        &format!("trap '' TERM\necho $$ > '{}/pid'", dir.to_string_lossy()),
    );
    log_tools(&dir);
    chats.start("closing", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("closing", &agent).await;
    events.until_step(&turn_id, "a").await;
    let pid = fs::read_to_string(dir.join("pid")).expect("read pid");
    let is_alive = || {
        let probe = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status();
        probe.expect("run kill").success()
    };

    tokio::select! {
        closed = chats.client.close_chat_thread(&chats.project_dir, "closing") => {
            panic!("closed before the client could hang up: {closed:?}");
        }
        () = close_has_begun(chats, "closing", &agent) => {}
    }
    assert!(is_alive(), "nothing left to wait for");
    let tools = Tools::given_to(&dir).await;
    assert!(!tools.answer().await, "it can still change the Project");
    chats
        .client
        .close_chat_thread(&chats.project_dir, "closing")
        .await
        .expect("close again");
    assert!(!is_alive(), "the agent still runs");
    studio.stop().await;
}

#[tokio::test]
async fn a_chat_setting_is_saved_even_if_the_client_hangs_up_meanwhile() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let dir = studio.agent_dir("slow");
    let agent = ScriptedAgent::held_open(dir.clone(), &[vec![]]);
    hold_start(&dir);
    chats.start("setting", &agent).await;
    let policy = FallbackPermissionPolicy::AutoApprove;
    assert_ne!(
        chats
            .saved("setting")
            .preferences
            .fallback_permission_policy,
        policy
    );
    let request = ChatSetConfigRequest {
        project_dir: chats.project_dir.to_string_lossy().into_owned(),
        thread_id: "setting".to_string(),
        config_id: None,
        value: None,
        fallback_permission_policy: Some(policy),
        profile: None,
        program: None,
        args: None,
    };
    tokio::select! {
        set = chats.client.set_chat_config(&request) => {
            panic!("set before the agent started: {set:?}");
        }
        () = wait_for_file(dir.join("started")) => {}
    }
    let_start(&dir);
    chats
        .saved_until("setting", "the new setting", |thread| {
            thread.preferences.fallback_permission_policy == policy
        })
        .await;
    studio.stop().await;
}

/// This agent takes its time to read its prompt, so that the client hangs up with half of it
/// written.
#[tokio::test]
async fn a_client_that_hangs_up_while_its_prompt_is_sent_leaves_a_working_chat() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let dir = studio.agent_dir("busy");
    let agent = ScriptedAgent::finishing(dir.clone(), &[vec![say("Heard.")]]);
    adapt(
        &dir,
        r#""result":{"sessionId":"sess-174"}}\n' "$id" ;;"#,
        r#""result":{"sessionId":"sess-174"}}\n' "$id"
      : > "$dir/busy"
      wait_for "$dir/read" ;;"#,
    );
    chats.start("busy", &agent).await;
    let mut request = chats.prompt_request("busy", &agent);
    request.prompt = "long ".repeat(100_000);
    tokio::select! {
        sent = chats.client.send_chat_prompt(&request) => {
            panic!("sent, but nobody read it: {sent:?}");
        }
        () = async {
            wait_for_file(dir.join("busy")).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        } => {}
    }
    fs::write(dir.join("read"), "").expect("let agent read");
    let read = chats.get_until("busy", "the turn's end", has_ended).await;
    read.turns.iter().for_each(assert_interrupted);

    let mut events = chats.listen().await;
    let request = chats.prompt_request("busy", &agent);
    let turn_id = prompt_until_taken(chats, &request).await;
    events.until_end(&turn_id).await;
    let read = chats.get("busy").await;
    assert_eq!(turn(&read, &turn_id).status, TurnStatus::Completed);
    assert_eq!(shown(turn(&read, &turn_id)), ["Heard."]);
    studio.stop().await;
}

#[tokio::test]
async fn an_agent_that_starts_too_late_leaves_the_next_one_its_tools() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let late_dir = studio.agent_dir("late");
    let late = ScriptedAgent::held_open(late_dir.clone(), &[vec![say("Never.")]]);
    log_tools(&late_dir);
    hold_start(&late_dir);
    let next_dir = studio.agent_dir("next");
    let next = ScriptedAgent::held_open(next_dir.clone(), &[vec![call("a")]]);
    log_tools(&next_dir);
    chats.start("tools", &late).await;

    let late_request = chats.prompt_request("tools", &late);
    let late_prompt = chats.client.send_chat_prompt(&late_request);
    let meanwhile = async {
        wait_for_file(late_dir.join("started")).await;
        chats
            .client
            .close_chat_thread(&chats.project_dir, "tools")
            .await
            .expect("close chat");
        chats.prompt("tools", &next).await;
        let tools = Tools::given_to(&next_dir).await;
        assert!(tools.answer().await);
        let_start(&late_dir);
        tools
    };
    let (late_prompted, tools) = tokio::join!(late_prompt, meanwhile);
    assert!(late_prompted.is_err(), "{late_prompted:?}");
    assert!(
        tools.answer().await,
        "the late agent took the tools away from the next one"
    );
    let late_tools = Tools::given_to(&late_dir).await;
    assert!(!late_tools.answer().await, "a closed chat's agent got in");
    let received = fs::read_to_string(late_dir.join("received")).expect("read agent log");
    assert!(
        !received.contains("session/prompt"),
        "a closed chat sent its prompt"
    );

    chats
        .client
        .close_chat_thread(&chats.project_dir, "tools")
        .await
        .expect("close chat");
    assert!(!tools.answer().await, "a closed chat's agent got in");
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

/// What a step puts out arrives in pieces as well.
#[tokio::test]
async fn the_start_of_a_secret_in_a_step_is_not_saved_before_the_rest_arrives() {
    let secret = "zonda-test-174-partial-0123456789";
    let (head, _) = secret.split_at(20);
    let output = |text: &str| {
        json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "a",
            "title": format!("Read {text}"), "rawOutput": { "lines": [format!("key={text}")] }
        })
    };
    let studio = Studio::start().await;
    studio.register_secrets(&[secret]).await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("step"),
        &[vec![call("a"), output(head)], vec![output(secret)]],
    );
    chats.start("step", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("step", &agent).await;
    let saved = chats
        .saved_until("step", "the step's output", |thread| {
            let steps = &turn(thread, &turn_id).steps;
            steps.first().is_some_and(|step| step.raw_output.is_some())
        })
        .await;
    let step = &turn(&saved, &turn_id).steps[0];
    assert_eq!(step.raw_output, Some(json!({ "lines": ["key="] })));
    assert_eq!(step.title, "Read ");
    assert_eq!(step.raw_input, Some(json!({ "command": "a" })));

    agent.open_gate(2);
    agent.open_gate(3);
    events.until_end(&turn_id).await;
    let saved = chats.saved("step");
    let step = &turn(&saved, &turn_id).steps[0];
    assert_eq!(
        step.raw_output,
        Some(json!({ "lines": ["key=[REDACTED]"] }))
    );
    studio.stop().await;
}

/// The user name alone is a secret too, so it would be replaced and the rest left standing.
#[tokio::test]
async fn the_start_of_a_secret_that_contains_another_is_not_saved() {
    let studio = Studio::start().await;
    studio
        .register_secrets(&["svc-user", "svc-user:hunter2-very-long-pass"])
        .await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("login"),
        &[
            vec![say("Login svc-user:hunter2-very-lo"), call("a")],
            vec![say("ng-pass works.")],
        ],
    );
    chats.start("login", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("login", &agent).await;
    let saved = chats
        .saved_until("login", "the first part", |thread| {
            !turn(thread, &turn_id).steps.is_empty()
        })
        .await;
    assert_eq!(shown(turn(&saved, &turn_id)), ["Login ", "#a"]);

    agent.open_gate(2);
    agent.open_gate(3);
    events.until_end(&turn_id).await;
    let saved = chats.saved("login");
    let text = &turn(&saved, &turn_id).assistant_text;
    assert_eq!(text, "Login [REDACTED] works.");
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
