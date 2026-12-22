//! What is said about unreadable chat files does not grow with the files or their number.

use zonda_acp::ChatStore;

#[test]
fn the_reason_a_chat_is_unreadable_is_short() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let store = ChatStore::new(tmp.path()).expect("store");
    let folder = store.thread_path("bad").expect("path");
    let folder = folder.parent().expect("folder");
    std::fs::create_dir_all(folder).expect("mkdir");
    let version = "\u{200B}".repeat(1_000_000);
    let bytes = format!(r#"{{"schema_version":"{version}"}}"#);
    std::fs::write(folder.join("bad.json"), bytes).expect("write");

    let scan = store.scan_threads().expect("scan");
    assert_eq!(scan.unreadable.len(), 1);
    let reason = &scan.unreadable[0].reason;
    assert!(!reason.is_empty());
    assert!(reason.len() <= 4_000, "{} bytes", reason.len());
}

#[test]
fn a_flood_of_unreadable_chats_is_counted_but_not_listed_whole() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let store = ChatStore::new(tmp.path()).expect("store");
    let folder = store.thread_path("bad").expect("path");
    let folder = folder.parent().expect("folder");
    std::fs::create_dir_all(folder).expect("mkdir");
    let names: Vec<String> = (0..250).map(|n| format!("bad-{n:03}")).collect();
    for name in &names {
        std::fs::write(folder.join(format!("{name}.json")), "{").expect("write");
    }

    let scan = store.scan_threads().expect("scan");
    let listed: Vec<&str> = scan.unreadable.iter().map(|chat| chat.id.as_str()).collect();
    assert_eq!(listed, names[..100]);
    assert_eq!(scan.more_unreadable, 150);
}
