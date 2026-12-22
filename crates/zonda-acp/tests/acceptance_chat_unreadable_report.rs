//! Ticket #174: the store names every chat it could not read and says why, so the user can be told.
//!
//! Assumes `ChatStore::scan_threads`, which returns what `list_threads` lists plus the chats left
//! out of it.

use std::fs;

use tempfile::TempDir;
use zonda_acp::{AgentProfileKind, ChatStore, ChatThread, ChatThreadScan, UnreadableChat};

#[test]
fn scan_reports_each_unreadable_chat_next_to_the_readable_ones() {
    let tmp = TempDir::new().expect("tempdir");
    let store = ChatStore::new(tmp.path()).expect("open store");

    let empty: ChatThreadScan = store.scan_threads().expect("scan without chats");
    assert!(empty.threads.is_empty() && empty.unreadable.is_empty());

    for (id, at) in [
        ("older", "2026-12-22T10:00:00Z"),
        ("newer", "2026-12-22T11:00:00Z"),
    ] {
        let thread = ChatThread::new(
            id.to_string(),
            "/projects/mixed".to_string(),
            AgentProfileKind::Mock,
            None,
            at.to_string(),
        )
        .expect("construct thread");
        store.save_thread(&thread).expect("save thread");
    }
    let healthy = store.scan_threads().expect("scan readable chats");
    assert!(healthy.unreadable.is_empty());

    let chats = store.chats_dir();
    fs::write(chats.join("malformed.json"), "{ not json").expect("write malformed");
    fs::copy(chats.join("older.json"), chats.join("wrong-id.json")).expect("copy to wrong id");
    // Neither of these is a chat, so neither is a chat that could not be loaded.
    fs::write(chats.join(".older.json.tmp"), "{ half").expect("write temp file");
    fs::write(chats.join("notes.txt"), "hello").expect("write notes");

    let scan = store.scan_threads().expect("scan mixed chats");
    assert_eq!(scan.threads, healthy.threads);
    assert_eq!(
        scan.threads,
        store.list_threads().expect("list mixed chats")
    );
    let mut reported: Vec<&str> = scan
        .unreadable
        .iter()
        .map(|chat: &UnreadableChat| chat.id.as_str())
        .collect();
    reported.sort_unstable();
    assert_eq!(reported, ["malformed", "wrong-id"]);
    for chat in &scan.unreadable {
        assert!(
            !chat.reason.trim().is_empty(),
            "`{}` has no reason",
            chat.id
        );
    }
}
