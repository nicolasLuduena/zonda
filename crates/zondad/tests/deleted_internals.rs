//! Someone deletes `.zonda/` while the daemon has the Project open.

use std::fs;

use tempfile::TempDir;
use zonda_doc::{INTERNALS_DIR_NAME, init_project_in_dir, read_copy_docs};
use zonda_proto::{Command, Transaction};
use zondad::{DaemonClient, DaemonConfig, start_daemon};

fn write_doc(name: &str) -> Transaction {
    Transaction::single(
        "Write",
        Command::UpsertCopyDoc {
            path: format!("docs/{name}.md"),
            content: name.to_string(),
        },
    )
    .expect("tx")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_goes_on_without_the_folder() {
    let tmp = TempDir::new().expect("tempdir");
    let (dir, _) = init_project_in_dir(&tmp.path().join("proj"), "Kept", "2026-12-22T10:00:00Z")
        .expect("init");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    client
        .dispatch_tx(&dir, write_doc("one"))
        .await
        .expect("edit");
    fs::remove_dir_all(dir.join(INTERNALS_DIR_NAME)).expect("delete .zonda");
    client.snapshot(&dir).await.expect("read the Project");
    client
        .dispatch_tx(&dir, write_doc("two"))
        .await
        .expect("edit again");

    assert_eq!(read_copy_docs(&dir).expect("docs").len(), 2);
    assert!(dir.join(INTERNALS_DIR_NAME).is_dir());
    daemon.shutdown().await.expect("shutdown");
}
