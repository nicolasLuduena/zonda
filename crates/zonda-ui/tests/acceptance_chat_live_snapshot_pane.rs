//! Ticket #174: the chat pane takes over a turn that is already running from what the daemon read
//! out for it, and goes on with the stream from there without losing, repeating or reordering
//! anything.
//!
//! Assumes `ChatPaneState::apply_thread_snapshot(thread, live_sequence)`.

use serde_json::json;
use zonda_ui::chat::{
    ChatAgentEvent, ChatAgentProfile, ChatPaneState, ChatStopReason, ChatThread,
    ChatToolCallStatus, ChatToolCallStep, ChatToolCallUpdate, ChatTurn, ChatTurnStatus,
};

const A: &str = "thread-a";
const B: &str = "thread-b";
const TURN: &str = "turn-1";

fn say(text: &str) -> ChatAgentEvent {
    ChatAgentEvent::MessageChunk {
        text: text.to_string(),
    }
}

fn call(id: &str) -> ChatAgentEvent {
    ChatAgentEvent::ToolCall(ChatToolCallStep {
        tool_call_id: id.to_string(),
        title: format!("Step {id}"),
        kind: None,
        status: ChatToolCallStatus::InProgress,
        raw_input: Some(json!({ "id": id })),
    })
}

fn update(id: &str) -> ChatAgentEvent {
    ChatAgentEvent::ToolCallUpdate(ChatToolCallUpdate {
        tool_call_id: id.to_string(),
        title: None,
        status: Some(ChatToolCallStatus::Completed),
        raw_output: Some(json!({ "ok": true })),
    })
}

/// The stream of one turn; event `n` has sequence `n + 1`.
fn stream() -> Vec<ChatAgentEvent> {
    vec![
        say("Primero «reviso» "),
        ChatAgentEvent::ThoughtChunk {
            text: "Hm.".to_string(),
        },
        say("todo ✓."),
        call("a"),
        call("b"),
        update("a"),
        say(" Then"),
        say(" this."),
        call("c"),
        update("b"),
        say(" Done."),
        update("c"),
    ]
}

fn empty_thread(id: &str) -> ChatThread {
    serde_json::from_value(json!({
        "schema_version": 1, "id": id, "project_dir": "/projects/live", "profile": "mock",
        "created_at": "2026-12-22T10:00:00Z", "updated_at": "2026-12-22T10:00:00Z", "turns": []
    }))
    .expect("empty thread")
}

/// A pane that watched thread A from the start of the turn and applied events `1..=upto`.
fn watching(upto: usize) -> ChatPaneState {
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(empty_thread(A));
    pane.begin_optimistic_turn(A, TURN, 1, "Go".to_string(), String::new());
    feed(&mut pane, 1, upto);
    pane
}

/// Hands the pane events `from..=upto` of the turn, as the WebSocket does.
fn feed(pane: &mut ChatPaneState, from: usize, upto: usize) {
    let events = stream();
    for sequence in from..=upto {
        pane.apply_agent_event(A, TURN, sequence as u64, events[sequence - 1].clone());
    }
}

/// Thread A as the daemon has it after event `upto` of the running turn.
fn daemon_copy(upto: usize) -> ChatThread {
    watching(upto).active_thread().expect("thread A").clone()
}

fn turn(pane: &ChatPaneState) -> &ChatTurn {
    let thread = pane.active_thread().expect("active thread");
    assert_eq!(thread.id, A);
    assert_eq!(thread.turns.len(), 1);
    &thread.turns[0]
}

#[test]
fn a_running_turn_is_taken_over_at_any_point_of_its_stream() {
    let all = stream().len();
    let whole = daemon_copy(all);
    for at in 0..=all {
        // The pane was somewhere else; some events the snapshot covers are still on their way.
        for first in at.saturating_sub(3).max(1)..=at + 1 {
            let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
            pane.select_loaded_thread(empty_thread(B));
            pane.apply_thread_snapshot(daemon_copy(at), Some(at as u64));
            assert_eq!(turn(&pane), &daemon_copy(at).turns[0]);
            assert!(pane.is_turn_running());
            feed(&mut pane, first, all);
            assert_eq!(
                turn(&pane),
                &whole.turns[0],
                "snapshot at {at}, events from {first}"
            );
        }
    }
}

#[test]
fn going_to_another_chat_and_back_keeps_the_whole_turn() {
    let all = stream().len();
    for (left, back) in [(0, 0), (0, 5), (4, 4), (4, 9), (3, all)] {
        let mut pane = watching(left);
        pane.apply_thread_snapshot(empty_thread(B), None);
        assert!(!pane.is_turn_running());
        feed(&mut pane, left + 1, back);
        assert_eq!(pane.active_thread(), Some(&empty_thread(B)));
        pane.apply_thread_snapshot(daemon_copy(back), Some(back as u64));
        feed(&mut pane, back + 1, all);
        assert_eq!(
            turn(&pane),
            &daemon_copy(all).turns[0],
            "left at {left}, back at {back}"
        );
    }
}

/// The answer to a read can arrive after events that happened later.
#[test]
fn a_snapshot_older_than_the_screen_takes_nothing_back() {
    let all = stream().len();
    for at in 0..=8 {
        let mut pane = watching(8);
        pane.apply_thread_snapshot(daemon_copy(at), Some(at as u64));
        assert_eq!(turn(&pane), &daemon_copy(8).turns[0], "snapshot at {at}");
        feed(&mut pane, 9, all);
        assert_eq!(turn(&pane), &daemon_copy(all).turns[0], "snapshot at {at}");
    }

    let mut pane = watching(all);
    let end = ChatAgentEvent::TurnCompleted {
        stop_reason: ChatStopReason::EndTurn,
    };
    assert!(pane.apply_agent_event(A, TURN, all as u64 + 1, end));
    let ended = turn(&pane).clone();
    pane.apply_thread_snapshot(daemon_copy(6), Some(6));
    assert_eq!(turn(&pane), &ended, "an ended turn does not run again");
    assert!(!pane.is_turn_running());
}

#[test]
fn a_newer_snapshot_fills_in_events_the_pane_missed() {
    let all = stream().len();
    let mut pane = watching(3);
    pane.set_cancel_requested(true);
    pane.apply_thread_snapshot(daemon_copy(7), Some(7));
    assert_eq!(turn(&pane), &daemon_copy(7).turns[0]);
    assert!(pane.cancel_requested(), "the turn still has to stop");
    feed(&mut pane, 5, all);
    assert_eq!(turn(&pane), &daemon_copy(all).turns[0]);
}

/// The daemon's copy of a finished turn is what counts, also when the pane still shows it running
/// because it never heard of the end.
#[test]
fn a_finished_turn_replaces_the_one_on_screen_and_frees_the_chat() {
    let all = stream().len();
    let mut finished = daemon_copy(all);
    finished.turns[0].status = ChatTurnStatus::Failed;
    finished.turns[0].stop_reason = Some(ChatStopReason::Error);
    finished.turns[0].error = Some("interrupted".to_string());
    finished.turns[0].completed_at = Some("2026-12-22T10:00:09Z".to_string());

    let mut pane = watching(5);
    pane.set_cancel_requested(true);
    pane.apply_thread_snapshot(finished.clone(), None);
    assert_eq!(turn(&pane), &finished.turns[0]);
    assert!(!pane.is_turn_running());
    assert!(!pane.cancel_requested());
    feed(&mut pane, 6, all);
    assert_eq!(turn(&pane), &finished.turns[0]);

    // The next turn counts its events from one again.
    pane.begin_optimistic_turn(A, "turn-2", 2, "Next".to_string(), String::new());
    assert!(pane.apply_agent_event(A, "turn-2", 1, say("New.")));
    let thread = pane.active_thread().expect("active thread");
    assert_eq!(thread.turns[0], finished.turns[0]);
    assert_eq!(thread.turns[1].assistant_text, "New.");
}
