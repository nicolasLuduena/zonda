//! Ticket #171: a chat turn shows its assistant text segments in order with the tool calls they
//! came between, live and after a reload, and turns persisted by v0.3.0 still show everything.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use zonda_ui::chat::{
    ChatAgentEvent, ChatAgentProfile, ChatPaneState, ChatStopReason, ChatThread,
    ChatToolCallRecord, ChatToolCallStatus, ChatToolCallStep, ChatToolCallUpdate, ChatTurn,
    ChatTurnItem, ChatTurnStatus,
};

const THREAD: &str = "thread-order";
const TURN: &str = "turn-1";

fn say(text: &str) -> ChatAgentEvent {
    ChatAgentEvent::MessageChunk {
        text: text.to_string(),
    }
}

fn think(text: &str) -> ChatAgentEvent {
    ChatAgentEvent::ThoughtChunk {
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

/// Streams `events` into a fresh pane as the daemon would and returns it.
fn stream(events: Vec<ChatAgentEvent>) -> ChatPaneState {
    let thread: ChatThread = serde_json::from_value(json!({
        "schema_version": 1, "id": THREAD, "project_dir": "/projects/order", "profile": "mock",
        "created_at": "2026-12-21T10:00:00Z", "updated_at": "2026-12-21T10:00:00Z", "turns": []
    }))
    .expect("empty thread");
    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(thread);
    pane.begin_optimistic_turn(
        THREAD,
        TURN,
        1,
        "Go".to_string(),
        "2026-12-21T10:00:01Z".to_string(),
    );
    for (idx, event) in events.into_iter().enumerate() {
        pane.apply_agent_event(THREAD, TURN, idx as u64 + 1, event);
    }
    pane
}

fn only_turn(pane: &ChatPaneState) -> &ChatTurn {
    let turns = &pane.active_thread().expect("active thread").turns;
    assert_eq!(turns.len(), 1);
    &turns[0]
}

/// The turn as readable tokens: `"#id"` for a step, the text itself for a segment.
fn shown(turn: &ChatTurn) -> Vec<String> {
    turn.ordered_items()
        .into_iter()
        .map(|item| match item {
            ChatTurnItem::Text(text) => text.to_string(),
            ChatTurnItem::Step(idx) => format!("#{}", turn.steps[idx].tool_call_id),
        })
        .collect()
}

fn turn_with(text: &str, offsets: &[Option<u64>]) -> ChatTurn {
    ChatTurn {
        turn_id: TURN.to_string(),
        turn_index: 1,
        prompt: "Go".to_string(),
        assistant_text: text.to_string(),
        thought_text: None,
        steps: offsets
            .iter()
            .enumerate()
            .map(|(idx, offset)| ChatToolCallRecord {
                tool_call_id: format!("s{idx}"),
                title: format!("Step {idx}"),
                kind: None,
                status: ChatToolCallStatus::Completed,
                raw_input: None,
                raw_output: None,
                text_offset: *offset,
            })
            .collect(),
        attachments: Vec::new(),
        status: ChatTurnStatus::Completed,
        stop_reason: Some(ChatStopReason::EndTurn),
        error: None,
        started_at: "2026-12-21T10:00:01Z".to_string(),
        completed_at: Some("2026-12-21T10:00:02Z".to_string()),
        snapshot_link: None,
        diff_summary: None,
    }
}

#[test]
fn streamed_text_stays_between_the_steps_it_arrived_between() {
    let pane = stream(vec![
        say("Primero «reviso» "),
        think("not part of the reply"),
        say("el proyecto ✓."),
        call("a"),
        call("b"),
        update("a"),
        say("Rendering all "),
        say("five slides for QA:"),
        // Neither finishing nor re-announcing an earlier step moves it.
        update("b"),
        call("a"),
        call("c"),
        // An update for a step never announced shows it where it arrived.
        say("Almost there."),
        update("d"),
        say("All good."),
    ]);
    let expected = [
        "Primero «reviso» el proyecto ✓.",
        "#a",
        "#b",
        "Rendering all five slides for QA:",
        "#c",
        "Almost there.",
        "#d",
        "All good.",
    ];
    assert_eq!(shown(only_turn(&pane)), expected);

    // The existing fields still hold the whole reply and every step, in arrival order.
    let turn = only_turn(&pane);
    assert_eq!(
        turn.assistant_text,
        "Primero «reviso» el proyecto ✓.Rendering all five slides for QA:Almost there.All good."
    );
    let ids: Vec<&str> = turn.steps.iter().map(|s| s.tool_call_id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "d"]);
}

/// The live half of `zondad`'s
/// `step_announced_again_is_one_step_in_its_first_place_with_its_last_status`: same turn, same
/// result.
#[test]
fn step_announced_again_shows_once_in_its_first_place_with_its_last_status() {
    let pane = stream(vec![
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
        ChatAgentEvent::ToolCall(ChatToolCallStep {
            tool_call_id: "c".to_string(),
            title: "Step c again".to_string(),
            kind: None,
            status: ChatToolCallStatus::Failed,
            raw_input: None,
        }),
        say("Five."),
    ]);
    let turn = only_turn(&pane);
    assert_eq!(
        shown(turn),
        ["One.", "#a", "Two.", "#b", "Three.", "#c", "Four.Five."]
    );
    let statuses: Vec<ChatToolCallStatus> = turn.steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        [
            ChatToolCallStatus::Completed,
            ChatToolCallStatus::Completed,
            ChatToolCallStatus::Failed,
        ]
    );
    assert_eq!(turn.steps[2].title, "Step c again");
    assert_eq!(turn.steps[2].raw_input, Some(json!({ "id": "c" })));
    assert_eq!(turn.steps[2].raw_output, Some(json!({ "ok": true })));
}

#[test]
fn order_is_right_at_every_moment_while_the_turn_streams() {
    let mut pane = stream(vec![]);
    let steps: [(ChatAgentEvent, &[&str]); 6] = [
        (call("a"), &["#a"]),
        (say("One"), &["#a", "One"]),
        (say(" more."), &["#a", "One more."]),
        (call("b"), &["#a", "One more.", "#b"]),
        (say("Two."), &["#a", "One more.", "#b", "Two."]),
        (
            ChatAgentEvent::TurnCompleted {
                stop_reason: ChatStopReason::EndTurn,
            },
            &["#a", "One more.", "#b", "Two."],
        ),
    ];
    for (idx, (event, expected)) in steps.into_iter().enumerate() {
        let sequence = idx as u64 + 1;
        assert!(pane.apply_agent_event(THREAD, TURN, sequence, event.clone()));
        assert_eq!(shown(only_turn(&pane)), expected, "after event {sequence}");
        // A replayed frame changes nothing.
        assert!(!pane.apply_agent_event(THREAD, TURN, sequence, event));
        assert_eq!(shown(only_turn(&pane)), expected);
    }
}

#[test]
fn order_survives_saving_and_reloading_the_thread() {
    let mut pane = stream(vec![
        say("Uno ✓"),
        call("a"),
        say("\n\n- dos\n- tres"),
        call("b"),
        call("c"),
        say("Fin."),
    ]);
    let before = shown(only_turn(&pane));
    assert_eq!(
        before,
        ["Uno ✓", "#a", "\n\n- dos\n- tres", "#b", "#c", "Fin."]
    );
    let saved =
        serde_json::to_string(pane.active_thread().expect("thread")).expect("serialize thread");

    let reloaded: ChatThread = serde_json::from_str(&saved).expect("reload thread");
    assert_eq!(&reloaded, pane.active_thread().expect("thread"));
    pane.select_loaded_thread(reloaded);
    assert_eq!(shown(only_turn(&pane)), before);

    // Streaming goes on in the right place after the reload.
    assert!(pane.apply_agent_event(THREAD, TURN, 7, call("d")));
    assert!(pane.apply_agent_event(THREAD, TURN, 8, say("Más.")));
    assert_eq!(
        shown(only_turn(&pane)),
        [
            "Uno ✓",
            "#a",
            "\n\n- dos\n- tres",
            "#b",
            "#c",
            "Fin.",
            "#d",
            "Más."
        ]
    );
}

#[test]
fn step_offsets_count_utf8_bytes_of_the_text_before_them() {
    // The wire format shared with the daemon (`zonda_acp::ToolCallRecord::text_offset`).
    let pane = stream(vec![call("a"), say("é✓"), call("b"), say("x"), call("c")]);
    let raw = serde_json::to_value(only_turn(&pane)).expect("turn to json");
    let offsets: Vec<&Value> = raw["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .map(|s| &s["text_offset"])
        .collect();
    assert_eq!(offsets, [&json!(0), &json!(5), &json!(6)]);
}

#[test]
fn blank_text_between_steps_is_not_a_segment() {
    let pane = stream(vec![
        say("\n"),
        call("a"),
        say("\n\n"),
        call("b"),
        say(" \t"),
    ]);
    assert_eq!(shown(only_turn(&pane)), ["#a", "#b"]);
    assert!(turn_with("", &[]).ordered_items().is_empty());
    assert_eq!(
        turn_with("Only text.", &[]).ordered_items(),
        [ChatTurnItem::Text("Only text.")]
    );
}

#[test]
fn v0_3_0_thread_shows_every_step_then_all_of_its_text() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/chat_thread_v0_3_0.json");
    let raw = fs::read_to_string(&path).expect("read v0.3.0 fixture");
    let thread: ChatThread = serde_json::from_str(&raw).expect("a v0.3.0 thread must still load");
    let original: Value = serde_json::from_str(&raw).expect("parse fixture");
    assert_eq!(
        serde_json::to_value(&thread.turns).expect("turns to json"),
        original["turns"],
        "loading a v0.3.0 thread must neither lose data nor invent ordering"
    );

    let mut pane = ChatPaneState::new(ChatAgentProfile::Mock);
    pane.select_loaded_thread(thread);
    let turn = only_turn(&pane);
    assert_eq!(turn.steps.len(), 12);
    // Nothing recorded where the text fell, so it reads as v0.3.0 showed it.
    let mut expected: Vec<ChatTurnItem<'_>> =
        (0..turn.steps.len()).map(ChatTurnItem::Step).collect();
    expected.push(ChatTurnItem::Text(&turn.assistant_text));
    assert_eq!(turn.ordered_items(), expected);
}

#[test]
fn hostile_offsets_never_panic_and_still_show_every_step_and_all_text() {
    let text = "é✓🙂 fin";
    let max = Some(u64::MAX);
    let cases: Vec<Vec<Option<u64>>> = vec![
        vec![max, max, max],
        vec![max, Some(0), Some(4)],
        vec![Some(9_999), None, Some(1)],
        vec![None, Some(3), None, Some(2), max, None],
        vec![Some(i64::MAX as u64), Some(u64::from(u32::MAX)), Some(5)],
        // Every byte, so also inside each multi-byte character.
        (0..=text.len() as u64 + 2).map(Some).collect(),
        (0..=text.len() as u64 + 2).rev().map(Some).collect(),
        vec![Some(6); 2_000],
    ];
    for offsets in cases {
        // Through JSON, as a tampered `.zonda/chats/` file would arrive.
        let raw = serde_json::to_string(&turn_with(text, &offsets)).expect("serialize");
        let turn: ChatTurn = serde_json::from_str(&raw).expect("hostile offsets still load");
        let items = turn.ordered_items();
        let steps: Vec<usize> = items
            .iter()
            .filter_map(|item| match item {
                ChatTurnItem::Step(idx) => Some(*idx),
                ChatTurnItem::Text(_) => None,
            })
            .collect();
        assert_eq!(
            steps,
            (0..offsets.len()).collect::<Vec<_>>(),
            "every step once, in recorded order"
        );
        let shown_text: String = items
            .iter()
            .filter_map(|item| match item {
                ChatTurnItem::Text(segment) => Some(*segment),
                ChatTurnItem::Step(_) => None,
            })
            .collect();
        let visible = |s: &str| s.split_whitespace().collect::<String>();
        assert_eq!(
            visible(&shown_text),
            visible(text),
            "all text once, in order"
        );
    }

    // An offset past the end means the end; one inside a character means before that character;
    // one that runs backwards stays behind the step before it.
    assert_eq!(shown(&turn_with("ab", &[Some(99)])), ["ab", "#s0"]);
    assert_eq!(shown(&turn_with("a✓b", &[Some(2)])), ["a", "#s0", "✓b"]);
    assert_eq!(
        shown(&turn_with("abc", &[Some(2), Some(1)])),
        ["ab", "#s0", "#s1", "c"]
    );
    assert_eq!(
        shown(&turn_with("abc", &[Some(2), None])),
        ["ab", "#s0", "#s1", "c"]
    );

    // Not a number at all: an error is fine, a panic is not.
    for bad in [json!(-1), json!(1.5), json!("3"), json!([0])] {
        let mut raw = serde_json::to_value(turn_with(text, &[Some(1)])).expect("to json");
        raw["steps"][0]["text_offset"] = bad;
        if let Ok(turn) = serde_json::from_value::<ChatTurn>(raw) {
            assert_eq!(turn.assistant_text, text);
            assert_eq!(turn.steps.len(), 1);
            let _ = turn.ordered_items();
        }
    }
}
