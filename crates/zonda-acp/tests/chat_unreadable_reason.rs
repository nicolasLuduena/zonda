//! What is said about an unreadable chat file does not grow with the file.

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
