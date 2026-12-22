//! The client learns how many chats could not be read, also when the daemon does not name them all.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths};

/// The `zondad` binary CI names, or the one next to `zonda-ui`, built when it is missing.
fn zondad_binary() -> PathBuf {
    if let Some(binary) = std::env::var_os("ZONDA_DAEMON_BIN").map(PathBuf::from)
        && binary.is_file()
    {
        return binary;
    }
    let ui = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let binary = ui.with_file_name(format!("zondad{}", std::env::consts::EXE_SUFFIX));
    if !binary.is_file() {
        let mut build = Command::new(env!("CARGO"));
        build.args(["build", "-p", "zondad", "--bin", "zondad"]);
        if ui.parent().is_some_and(|dir| dir.ends_with("release")) {
            build.arg("--release");
        }
        assert!(build.status().expect("run cargo").success());
    }
    binary
}

#[tokio::test]
async fn every_unreadable_chat_is_counted() {
    let tmp = TempDir::new().expect("tempdir");
    let path = |name: &str| tmp.path().join(name);
    let (dir, project) =
        init_project_in_dir(&path("projects/Flood"), "Flood", "2026-12-22T10:00:00Z")
            .expect("init project");
    save_project_dir(&dir, &project).expect("save project");
    let chats = dir.join(".zonda/chats");
    fs::create_dir_all(&chats).expect("create chats folder");
    for n in 0..130 {
        fs::write(chats.join(format!("bad-{n:03}.json")), "{").expect("write broken chat");
    }

    let daemon = DaemonConnection::connect_or_spawn(&DaemonPaths {
        runtime_dir: path("runtime"),
        config_dir: path("config"),
        projects_dir: path("projects"),
        daemon_bin_override: Some(zondad_binary()),
    })
    .await
    .expect("start daemon");
    let listing = daemon.chat_listing(&dir).await;
    daemon.shutdown().await.expect("shutdown daemon");

    let listing = listing.expect("list chats");
    assert_eq!(listing.unreadable.len() + listing.more_unreadable, 130);
    assert!(listing.more_unreadable > 0, "the list has a limit");
}
