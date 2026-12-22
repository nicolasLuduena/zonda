//! Ticket #171: persisted `.zonda/chats/` threads keep where each tool-call step fell in the
//! assistant's text (`ToolCallRecord::text_offset`), and threads written by v0.3.0 still load.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    AgentProfileKind, CHATS_DIR_NAME, ChatStore, ChatThread, ChatTurn, StopReason, ToolCallRecord,
    ToolCallStatus, TurnStatus,
};

const V0_3_0_THREAD_ID: &str = "thread-v030";

/// A chat thread file exactly as the v0.3.0 daemon wrote it: `assistant_text` plus `steps`, with
/// no ordering data anywhere.
fn v0_3_0_thread_json() -> String {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/chat_thread_v0_3_0.json");
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn project_with_chats() -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("order-project");
    let chats_dir = project_dir.join(".zonda").join(CHATS_DIR_NAME);
    fs::create_dir_all(&chats_dir).expect("create .zonda/chats");
    (tmp, project_dir, chats_dir)
}

fn step(id: &str, text_offset: Option<u64>) -> ToolCallRecord {
    ToolCallRecord {
        tool_call_id: id.to_string(),
        title: format!("Step {id}"),
        kind: None,
        status: ToolCallStatus::Completed,
        raw_input: None,
        raw_output: None,
        text_offset,
    }
}

fn thread_with_steps(id: &str, text: &str, steps: Vec<ToolCallRecord>) -> ChatThread {
    let mut thread = ChatThread::new(
        id.to_string(),
        "/projects/order".to_string(),
        AgentProfileKind::Mock,
        None,
        "2026-12-21T10:00:00Z".to_string(),
    )
    .expect("construct thread");
    thread.turns.push(ChatTurn {
        turn_id: "turn-1".to_string(),
        turn_index: 1,
        prompt: "Render the slides".to_string(),
        assistant_text: text.to_string(),
        thought_text: None,
        steps,
        attachments: Vec::new(),
        status: TurnStatus::Completed,
        stop_reason: Some(StopReason::EndTurn),
        error: None,
        started_at: "2026-12-21T10:00:01Z".to_string(),
        completed_at: Some("2026-12-21T10:00:02Z".to_string()),
        snapshot_link: None,
        diff_summary: None,
    });
    thread
}

#[test]
fn v0_3_0_thread_loads_with_every_step_and_all_text_and_resaves_unchanged() {
    let (_tmp, project_dir, chats_dir) = project_with_chats();
    let raw = v0_3_0_thread_json();
    assert!(
        !raw.contains("text_offset"),
        "the v0.3.0 fixture must stay free of ordering data"
    );
    let original: Value = serde_json::from_str(&raw).expect("parse v0.3.0 fixture");
    let file = chats_dir.join(format!("{V0_3_0_THREAD_ID}.json"));
    fs::write(&file, &raw).expect("write v0.3.0 thread");

    let store = ChatStore::new(&project_dir).expect("open store");
    let thread = store
        .load_thread(V0_3_0_THREAD_ID)
        .expect("a v0.3.0 thread must still load");

    assert_eq!(thread.turns.len(), 1);
    let turn = &thread.turns[0];
    assert_eq!(
        Some(turn.assistant_text.as_str()),
        original["turns"][0]["assistant_text"].as_str(),
        "all assistant text must survive"
    );
    let original_steps = original["turns"][0]["steps"].as_array().expect("steps");
    assert_eq!(turn.steps.len(), original_steps.len());
    for (loaded, written) in turn.steps.iter().zip(original_steps) {
        assert_eq!(
            Some(loaded.tool_call_id.as_str()),
            written["tool_call_id"].as_str()
        );
        assert_eq!(Some(loaded.title.as_str()), written["title"].as_str());
        assert_eq!(
            loaded.text_offset, None,
            "a step without ordering data must say so instead of inventing a position"
        );
    }

    let listed = store.list_threads().expect("v0.3.0 threads still list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].turn_count, 1);

    store.save_thread(&thread).expect("resave v0.3.0 thread");
    let resaved: Value =
        serde_json::from_str(&fs::read_to_string(&file).expect("read resaved")).expect("parse");
    assert_eq!(
        resaved, original,
        "resaving an old thread must neither lose data nor invent ordering"
    );
}

#[test]
fn step_text_offsets_survive_save_and_load() {
    let (_tmp, project_dir, chats_dir) = project_with_chats();
    let store = ChatStore::new(&project_dir).expect("open store");
    let intro = "Rendering «cinco» slides ✓: ";
    let text = format!("{intro}All slides look right.");
    let end = text.len() as u64;
    let middle = intro.len() as u64;
    let thread = thread_with_steps(
        "thread-ordered",
        &text,
        vec![
            step("a", Some(0)),
            step("b", Some(middle)),
            step("c", Some(middle)),
            step("d", Some(end)),
        ],
    );
    store.save_thread(&thread).expect("save");

    let raw: Value = serde_json::from_str(
        &fs::read_to_string(chats_dir.join("thread-ordered.json")).expect("read saved thread"),
    )
    .expect("parse saved thread");
    let persisted: Vec<&Value> = raw["turns"][0]["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .map(|s| &s["text_offset"])
        .collect();
    assert_eq!(
        persisted,
        [&json!(0), &json!(middle), &json!(middle), &json!(end)]
    );
    assert_eq!(raw["turns"][0]["assistant_text"], json!(text));

    let reloaded = store.load_thread("thread-ordered").expect("reload");
    assert_eq!(reloaded, thread);
}

#[test]
fn hostile_step_offsets_in_a_chat_file_never_panic_or_drop_content() {
    let (_tmp, project_dir, chats_dir) = project_with_chats();
    let store = ChatStore::new(&project_dir).expect("open store");
    let text = "é✓🙂 text";
    let base = thread_with_steps(
        "thread-hostile",
        text,
        vec![step("a", None), step("b", None), step("c", None)],
    );
    let file = chats_dir.join("thread-hostile.json");

    // Well-typed numbers that cannot be positions in the text: past the end, inside a multi-byte
    // character, running backwards, or only on some steps.
    for offsets in [
        [json!(u64::MAX), json!(u64::MAX), json!(u64::MAX)],
        [json!(1), json!(3), json!(7)],
        [json!(9_999), json!(0), json!(4)],
        [Value::Null, json!(i64::MAX), Value::Null],
    ] {
        let mut raw = serde_json::to_value(&base).expect("thread to json");
        for (idx, offset) in offsets.iter().enumerate() {
            raw["turns"][0]["steps"][idx]["text_offset"] = offset.clone();
        }
        fs::write(&file, raw.to_string()).expect("write hostile thread");
        let loaded = store
            .load_thread("thread-hostile")
            .unwrap_or_else(|err| panic!("offsets {offsets:?} must not lose the thread: {err}"));
        assert_eq!(loaded.turns[0].assistant_text, text);
        let ids: Vec<&str> = loaded.turns[0]
            .steps
            .iter()
            .map(|s| s.tool_call_id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b", "c"], "offsets {offsets:?}");
        store
            .save_thread(&loaded)
            .expect("a loaded thread can be saved again");
    }

    // Values that are not offsets at all may be refused, but only as an error.
    for bad in [
        json!(-1),
        json!(1.5),
        json!("3"),
        json!([1]),
        json!({ "at": 1 }),
    ] {
        let mut raw = serde_json::to_value(&base).expect("thread to json");
        raw["turns"][0]["steps"][1]["text_offset"] = bad.clone();
        fs::write(&file, raw.to_string()).expect("write malformed thread");
        if let Ok(loaded) = store.load_thread("thread-hostile") {
            assert_eq!(loaded.turns[0].assistant_text, text, "value {bad}");
            assert_eq!(loaded.turns[0].steps.len(), 3, "value {bad}");
        }
    }
}
