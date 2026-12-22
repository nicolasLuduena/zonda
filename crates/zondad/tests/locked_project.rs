//! Another program holds the lock of a Project. Only requests for that Project wait for it.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{INTERNALS_DIR_NAME, init_project_in_dir, read_copy_docs};
use zonda_engine::{PROJECT_LOCK_FILE_NAME, ProjectEngine};
use zonda_proto::{Command, Transaction};
use zondad::{DaemonClient, DaemonConfig, start_daemon};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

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

fn new_project(root: &Path, name: &str) -> PathBuf {
    let (dir, _) = init_project_in_dir(&root.join(name), name, TIMESTAMP).expect("init");
    // The first edit makes this file. Opening a Project waits for the lock only if it is there.
    let lock_file = dir.join(INTERNALS_DIR_NAME).join(PROJECT_LOCK_FILE_NAME);
    fs::write(lock_file, b"").expect("lock file");
    dir
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_requests_do_not_wait_for_a_locked_project() {
    let tmp = TempDir::new().expect("tempdir");
    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: tmp.path().join("rt"),
        config_dir: Some(tmp.path().join("cfg")),
        projects_dir: Some(tmp.path().join("projects")),
    })
    .await
    .expect("start daemon");
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    // More of them than the daemon has worker threads. One is not open in the daemon yet.
    let locked = ["a", "b", "c"].map(|name| new_project(tmp.path(), name));
    for dir in &locked[1..] {
        client.snapshot(dir).await.expect("open");
    }
    let free = new_project(tmp.path(), "free");

    let mut outside = locked
        .each_ref()
        .map(|dir| ProjectEngine::open(dir).expect("open outside"));
    let locks = outside
        .each_mut()
        .map(|engine| engine.lock_for_edit().expect("lock"));
    let waiting = locked.clone().map(|dir| {
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        tokio::spawn(async move { client.dispatch_tx(&dir, write_doc("daemon")).await })
    });

    for round in 0..20 {
        client.health().await.expect("health");
        client
            .dispatch_tx(&free, write_doc(&format!("doc-{round}")))
            .await
            .expect("edit another Project");
    }
    let new_dir = tmp.path().join("new");
    fs::create_dir(&new_dir).expect("mkdir");
    let new = new_project(&new_dir, "new");
    client.snapshot(&new).await.expect("open another Project");
    assert!(
        waiting.iter().all(|request| !request.is_finished()),
        "the lock is still held"
    );

    for engine in &mut outside {
        engine
            .commit(write_doc("outside"), TIMESTAMP)
            .expect("edit outside");
    }
    drop(locks);
    for (dir, request) in locked.iter().zip(waiting) {
        let response = request.await.expect("join").expect("edit after the wait");
        assert_eq!(response.revision, 2, "made on top of the edit outside");
        assert_eq!(read_copy_docs(dir).expect("docs").len(), 2);
    }
    daemon.shutdown().await.expect("shutdown");
}
