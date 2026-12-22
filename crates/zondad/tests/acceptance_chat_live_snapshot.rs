//! Ticket #174: a chat read during a turn says which events of the stream it already contains, so
//! a client can go on from it, and a chat list names the chats that could not be read.
//!
//! Assumes `ChatThreadResponse::live_sequence` and `ChatThreadListResponse::unreadable`.
#![cfg(unix)]

mod chat_support;

use chat_support::*;
use serde_json::Value;
use zonda_acp::{AgentEvent, TurnStatus};
use zondad::ChatThreadResponse;

async fn read(chats: &Chats, thread_id: &str) -> ChatThreadResponse {
    chats
        .client
        .get_chat_thread(&chats.project_dir, thread_id)
        .await
        .expect("read thread")
}

#[tokio::test]
async fn a_read_during_a_turn_holds_exactly_the_events_up_to_its_position() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let updates: Vec<Value> = (0..240)
        .map(|n| match n % 12 {
            5 => call(&format!("s{n}")),
            9 => update(&format!("s{}", n - 4)),
            10 => think(&format!("t{n} ")),
            _ => say(&format!("w{n} ✓ ")),
        })
        .collect();
    let agent = ScriptedAgent::trickling(studio.agent_dir("busy"), &updates);
    chats.start("busy", &agent).await;
    assert_eq!(read(chats, "busy").await.live_sequence, None);

    let mut events = chats.listen().await;
    let turn_id = chats.prompt("busy", &agent).await;
    let mut reads = Vec::new();
    let last = loop {
        let response = read(chats, "busy").await;
        if turn(&response.thread, &turn_id).status != TurnStatus::Running {
            break response;
        }
        reads.push(response);
    };
    assert_eq!(
        last.live_sequence, None,
        "nothing more follows a finished turn"
    );

    let streamed = events.until_end(&turn_id).await;
    let end = streamed.last().expect("terminal event").0;
    let mut in_the_middle = 0;
    for response in &reads {
        let live = turn(&response.thread, &turn_id);
        let at = response
            .live_sequence
            .expect("a running turn has a position in its stream");
        let split = streamed.partition_point(|(sequence, _)| *sequence <= at);
        let (covered, rest) = streamed.split_at(split);
        assert_eq!(shown(live), follow(Vec::new(), covered), "read at {at}");
        let thoughts: String = covered
            .iter()
            .filter_map(|(_, event)| match event {
                AgentEvent::ThoughtChunk { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(live.thought_text.clone().unwrap_or_default(), thoughts);
        let finished = covered
            .iter()
            .filter(|(_, event)| matches!(event, AgentEvent::ToolCallUpdate(_)))
            .count();
        let with_output = live.steps.iter().filter(|s| s.raw_output.is_some());
        assert_eq!(with_output.count(), finished, "read at {at}");
        assert_eq!(
            follow(shown(live), rest),
            shown(turn(&last.thread, &turn_id)),
            "going on from the read at {at}"
        );
        in_the_middle += usize::from(at > 0 && at < end);
    }
    assert!(in_the_middle > 0, "no read fell in the middle of the turn");
    studio.stop().await;
}

/// Redaction changes the length of the text, but not which events it stands for.
#[tokio::test]
async fn the_position_is_right_when_the_read_is_redacted() {
    let secret = "zonda-test-174-secret-0123456789";
    let studio = Studio::start().await;
    studio.register_secrets(&[secret]).await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::held_open(
        studio.agent_dir("held"),
        &[
            vec![say(&format!("Key {secret}.")), call("a")],
            vec![say(" Then more.")],
        ],
    );
    chats.start("held", &agent).await;
    let mut events = chats.listen().await;
    let turn_id = chats.prompt("held", &agent).await;
    let (at, _) = events
        .until_step(&turn_id, "a")
        .await
        .pop()
        .expect("step event");
    chats
        .get_until("held", "the step", |thread| {
            !turn(thread, &turn_id).steps.is_empty()
        })
        .await;
    let live = read(chats, "held").await;
    assert_eq!(live.live_sequence, Some(at));

    agent.open_gate(2);
    agent.open_gate(3);
    let rest = events.until_end(&turn_id).await;
    let done = read(chats, "held").await;
    assert_eq!(done.live_sequence, None);
    assert_eq!(
        follow(shown(turn(&live.thread, &turn_id)), &rest),
        shown(turn(&done.thread, &turn_id))
    );
    studio.stop().await;
}

#[tokio::test]
async fn a_chat_list_names_the_chats_that_could_not_be_read() {
    let studio = Studio::start().await;
    let chats = &studio.chats;
    let agent = ScriptedAgent::finishing(studio.agent_dir("any"), &[vec![say("Hello.")]]);
    chats.start("good", &agent).await;
    let list = async || {
        chats
            .client
            .list_chat_threads(&chats.project_dir)
            .await
            .expect("list chats")
    };
    assert!(list().await.unreadable.is_empty());

    let good = std::fs::read(chats.file("good")).expect("read chat file");
    chats.write_file("wrong-id", &good);
    chats.write_file("malformed", b"{ not json");
    let mixed = list().await;
    assert_eq!(mixed.threads.len(), 1);
    assert_eq!(mixed.threads[0].id, "good");
    let mut named: Vec<&str> = mixed
        .unreadable
        .iter()
        .map(|chat| chat.id.as_str())
        .collect();
    named.sort_unstable();
    assert_eq!(named, ["malformed", "wrong-id"]);
    assert!(mixed.unreadable.iter().all(|chat| !chat.reason.is_empty()));
    studio.stop().await;
}
