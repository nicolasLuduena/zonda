//! Ticket #174: one chat file that cannot be read does not take the other chats of the Project
//! with it, and no unreadable file is changed on disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use tempfile::TempDir;
use zonda_acp::{
    AgentProfileKind, CHAT_SCHEMA_VERSION, ChatStore, ChatThread, DEFAULT_MAX_CHAT_FILE_BYTES,
};

fn project() -> (TempDir, ChatStore) {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path().join("project");
    fs::create_dir_all(&dir).expect("project dir");
    let store = ChatStore::new(&dir).expect("open store");
    (tmp, store)
}

fn thread(id: &str, updated_at: &str) -> ChatThread {
    ChatThread::new(
        id.to_string(),
        "/projects/mixed".to_string(),
        AgentProfileKind::Mock,
        None,
        updated_at.to_string(),
    )
    .expect("construct thread")
}

/// Chat files nobody can read as a chat, by thread id.
fn unreadable_files() -> BTreeMap<&'static str, Vec<u8>> {
    let valid = serde_json::to_string_pretty(&thread("someone-else", "2026-12-22T09:00:00Z"))
        .expect("serialize thread");
    let newer = json!({
        "schema_version": CHAT_SCHEMA_VERSION + 1,
        "id": "newer-schema",
        "messages": [{ "role": "user", "text": "written by a later Zonda" }]
    });
    let mut oversized = valid.clone().into_bytes();
    oversized.resize(DEFAULT_MAX_CHAT_FILE_BYTES + 1, b' ');
    BTreeMap::from([
        ("malformed", b"{ \"schema_version\": 1, \"id\": ".to_vec()),
        ("truncated", valid.as_bytes()[..valid.len() / 2].to_vec()),
        ("empty", Vec::new()),
        ("not-utf8", vec![0xff, 0xfe, 0x00, 0x7b]),
        ("too-deep", "[".repeat(500).into_bytes()),
        ("wrong-id", valid.into_bytes()),
        ("newer-schema", newer.to_string().into_bytes()),
        ("oversized", oversized),
    ])
}

fn chat_file(store: &ChatStore, id: &str) -> PathBuf {
    store.chats_dir().join(format!("{id}.json"))
}

fn assert_unchanged(path: &Path, bytes: &[u8]) {
    let now = fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert!(now == bytes, "{} changed on disk", path.display());
}

fn listed_ids(store: &ChatStore) -> Vec<String> {
    store
        .list_threads()
        .expect("an unreadable chat file must not fail the listing")
        .into_iter()
        .map(|summary| summary.id)
        .collect()
}

#[test]
fn each_kind_of_unreadable_file_leaves_the_other_chats_listed() {
    for (id, bytes) in unreadable_files() {
        let (_tmp, store) = project();
        for (id, at) in [
            ("older", "2026-12-22T10:00:00Z"),
            ("newest", "2026-12-22T12:00:00Z"),
            ("middle", "2026-12-22T11:00:00Z"),
        ] {
            store.save_thread(&thread(id, at)).expect("save thread");
        }
        let file = chat_file(&store, id);
        fs::write(&file, &bytes).expect("write unreadable file");

        let listed = store
            .list_threads()
            .unwrap_or_else(|err| panic!("`{id}` failed the whole listing: {err}"));
        let ids: Vec<&str> = listed.iter().map(|summary| summary.id.as_str()).collect();
        assert_eq!(ids, ["newest", "middle", "older"], "next to `{id}`");
        assert!(
            store.load_thread(id).is_err(),
            "`{id}` must not load as if it were fine"
        );
        assert_unchanged(&file, &bytes);
    }
}

#[test]
fn unreadable_files_stay_untouched_while_the_other_chats_are_used() {
    let (_tmp, store) = project();
    store
        .save_thread(&thread("good", "2026-12-22T10:00:00Z"))
        .expect("save thread");
    let bad = unreadable_files();
    for (id, bytes) in &bad {
        fs::write(chat_file(&store, id), bytes).expect("write unreadable file");
    }

    assert_eq!(listed_ids(&store), ["good"]);
    let mut good = store.load_thread("good").expect("load good thread");
    good.title = Some("Renamed".to_string());
    store.save_thread(&good).expect("save good thread");
    store
        .save_thread(&thread("second", "2026-12-22T11:00:00Z"))
        .expect("save new thread");
    assert_eq!(listed_ids(&store), ["second", "good"]);

    for (id, bytes) in &bad {
        assert_unchanged(&chat_file(&store, id), bytes);
    }
    assert_eq!(
        fs::read_dir(store.chats_dir()).expect("read chats").count(),
        bad.len() + 2,
        "no chat file may be moved, renamed or added"
    );
}

#[test]
fn a_project_with_only_unreadable_chats_lists_none_of_them() {
    let (_tmp, store) = project();
    fs::create_dir_all(store.chats_dir()).expect("chats dir");
    for (id, bytes) in unreadable_files() {
        fs::write(chat_file(&store, id), bytes).expect("write unreadable file");
    }
    assert!(listed_ids(&store).is_empty());
}

/// Not files at all, or files that are not the Project's: skipped like the rest, never followed.
#[cfg(unix)]
#[test]
fn a_folder_or_an_escaping_symlink_named_like_a_chat_is_skipped() {
    let (tmp, store) = project();
    store
        .save_thread(&thread("good", "2026-12-22T10:00:00Z"))
        .expect("save thread");
    fs::create_dir(chat_file(&store, "folder")).expect("folder named like a chat");
    let outside = tmp.path().join("outside.json");
    let secret = serde_json::to_vec(&thread("escaped", "2026-12-22T12:00:00Z")).expect("serialize");
    fs::write(&outside, &secret).expect("write outside file");
    std::os::unix::fs::symlink(&outside, chat_file(&store, "escaped")).expect("symlink");

    assert_eq!(listed_ids(&store), ["good"]);
    assert_unchanged(&outside, &secret);
}
