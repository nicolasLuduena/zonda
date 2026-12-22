//! Ticket #174: events that arrive after their turn has ended change neither that turn nor the
//! one that runs now.

use serde_json::json;
use zonda_ui::chat::{
    ChatAgentEvent, ChatAgentProfile, ChatPaneState, ChatStopReason, ChatThread,
    ChatToolCallStatus, ChatToolCallStep, ChatToolCallUpdate, ChatTurnStatus,
};

const THREAD: &str = "thread-late";

fn say(text: &str) -> ChatAgentEvent {
    ChatAgentEvent::MessageChunk {
        text: text.to_string(),
    }
}

fn end(stop_reason: ChatStopReason) -> ChatAgentEvent {
    ChatAgentEvent::TurnCompleted { stop_reason }
}

fn call(id: &str) -> ChatAgentEvent {
    ChatAgentEvent::ToolCall(ChatToolCallStep {
        tool_call_id: id.to_string(),
        title: format!("Step {id}"),
        kind: None,
        status: ChatToolCallStatus::InProgress,
        raw_input: None,
    })
}

/// One of each kind of event an agent can still have on its way.
fn late_events() -> Vec<ChatAgentEvent> {
    vec![
        say(" Late."),
        ChatAgentEvent::ThoughtChunk {
            text: "Late thought.".to_string(),
        },
        call("late"),
        ChatAgentEvent::ToolCallUpdate(ChatToolCallUpdate {
            tool_call_id: "a".to_string(),
            title: Some("Renamed late".to_string()),
            status: Some(ChatToolCallStatus::Failed),
            raw_output: Some(json!("late")),
        }),
        end(ChatStopReason::EndTurn),
        end(ChatStopReason::Cancelled),
        ChatAgentEvent::TurnFailed {
            error: "late failure".to_string(),
        },
    ]
}

/// A thread as the daemon saved it, with one turn per status.
fn saved_thread(statuses: &[(&str, &str)]) -> ChatThread {
    let turns: Vec<_> = statuses
        .iter()
        .enumerate()
        .map(|(idx, (status, stop_reason))| {
            json!({
                "turn_id": format!("turn-{}", idx + 1), "turn_index": idx + 1, "prompt": "Go",
                "assistant_text": "One. Two.", "thought_text": "Hm.",
                "steps": [{
                    "tool_call_id": "a", "title": "Step a", "status": "completed", "text_offset": 4
                }],
                "status": status, "stop_reason": stop_reason,
                "started_at": "2026-12-22T10:00:00Z", "completed_at": "2026-12-22T10:00:09Z"
            })
        })
        .collect();
    serde_json::from_value(json!({
        "schema_version": 1, "id": THREAD, "project_dir": "/projects/late", "profile": "mock",
        "created_at": "2026-12-22T10:00:00Z", "updated_at": "2026-12-22T10:00:00Z", "turns": turns
    }))
    .expect("saved thread")
}

#[test]
fn late_events_do_not_change_a_turn_loaded_as_finished() {
    let thread = saved_thread(&[
        ("completed", "end_turn"),
        ("cancelled", "cancelled"),
        ("failed", "error"),
    ]);
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(thread.clone());
    for turn in &thread.turns {
        for (idx, event) in late_events().into_iter().enumerate() {
            pane.apply_agent_event(THREAD, &turn.turn_id, idx as u64 + 10, event.clone());
            assert_eq!(
                pane.active_thread(),
                Some(&thread),
                "{event:?} changed a {:?} turn",
                turn.status
            );
        }
    }
    assert_eq!(pane.chat_error(), None, "an old turn's failure is not news");
    assert!(!pane.is_turn_running());
}

#[test]
fn late_events_do_not_change_a_turn_that_ended_on_screen() {
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(saved_thread(&[]));
    pane.begin_optimistic_turn(THREAD, "turn-1", 1, "Go".to_string(), String::new());
    for (idx, event) in [say("One."), call("a"), end(ChatStopReason::EndTurn)]
        .into_iter()
        .enumerate()
    {
        assert!(pane.apply_agent_event(THREAD, "turn-1", idx as u64 + 1, event));
    }
    let ended = pane.active_thread().expect("active thread").clone();
    assert_eq!(ended.turns[0].status, ChatTurnStatus::Completed);
    for (idx, event) in late_events().into_iter().enumerate() {
        pane.apply_agent_event(THREAD, "turn-1", idx as u64 + 4, event.clone());
        assert_eq!(pane.active_thread(), Some(&ended), "{event:?}");
    }
    assert_eq!(pane.chat_error(), None);
}

#[test]
fn late_events_of_an_old_turn_leave_the_running_one_alone() {
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(saved_thread(&[("completed", "end_turn")]));
    pane.begin_optimistic_turn(THREAD, "turn-2", 2, "Next".to_string(), String::new());
    assert!(pane.apply_agent_event(THREAD, "turn-2", 1, say("New.")));
    pane.set_cancel_requested(true);
    let before = pane.active_thread().expect("active thread").clone();

    for (idx, event) in late_events().into_iter().enumerate() {
        pane.apply_agent_event(THREAD, "turn-1", idx as u64 + 10, event.clone());
        assert_eq!(pane.active_thread(), Some(&before), "{event:?}");
        assert!(
            pane.cancel_requested(),
            "{event:?} of turn-1 answered the cancel of turn-2"
        );
    }
    assert!(pane.is_turn_running());
    assert_eq!(pane.chat_error(), None);
    assert!(pane.apply_agent_event(THREAD, "turn-2", 2, end(ChatStopReason::Cancelled)));
    assert!(!pane.is_turn_running());
    assert!(!pane.cancel_requested());
}
