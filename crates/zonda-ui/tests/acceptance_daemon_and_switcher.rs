use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{PROJECT_FILE_NAME, init_project_in_dir};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths, DiscoveryRecord, ReadOnlyMirror, WsEvent};

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let current = std::env::current_exe().expect("current_exe");
    let target_profile = current
        .parent()
        .and_then(|p| {
            if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                p.parent()
            } else {
                Some(p)
            }
        })
        .expect("target profile dir");
    let candidate = target_profile.join(if cfg!(windows) { "zondad.exe" } else { "zondad" });
    if candidate.is_file() {
        return candidate;
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let mut cmd = std::process::Command::new("cargo");
    cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
        .current_dir(root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build zondad binary");
    assert!(
        out.status.success(),
        "building zondad failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built zondad binary at {}",
        candidate.display()
    );
    candidate
}

#[tokio::test]
async fn auto_spawns_zondad_with_0600_discovery_and_authenticates() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    assert!(
        !runtime_dir.join("daemon.json").exists(),
        "no pre-started daemon should exist before connect_or_spawn"
    );

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("auto-spawn and authenticate to zondad");

    let discovery_path = runtime_dir.join("daemon.json");
    assert!(discovery_path.is_file(), "daemon.json must be published");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(&discovery_path)
            .expect("stat daemon.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "daemon.json must have mode 0600");

        let dir_mode = fs::metadata(&runtime_dir)
            .expect("stat runtime_dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "runtime_dir must have mode 0700");
    }

    let record = DiscoveryRecord::read_from_dir(&runtime_dir).expect("read discovery record");
    let debug_text = format!("{record:?}");
    assert!(
        !debug_text.contains(&record.token) && debug_text.contains("[REDACTED]"),
        "DiscoveryRecord Debug must redact bearer token"
    );

    let health = conn.health().await.expect("authenticated health check");
    assert_eq!(health.status, "ok");
    assert_eq!(health.pid, record.pid);

    conn.shutdown().await.expect("shutdown spawned test daemon");
}

#[tokio::test]
async fn projects_switcher_creates_default_opens_arbitrary_folder_and_switches_recent() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let arbitrary_dir = tmp.path().join("external-client-work").join("SummerReel");

    init_project_in_dir(&arbitrary_dir, "Summer Reel", "2026-12-15T00:00:00Z")
        .expect("init external folder");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn");

    // 1. Create a new default Project inside projects_dir
    let created = conn
        .new_project("Launch Campaign", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("create new default project");
    let created_dir = PathBuf::from(&created.project_dir);
    assert!(
        created_dir.starts_with(fs::canonicalize(&projects_dir).expect("canonical projects_dir")),
        "default new project must live under projects_dir: {}",
        created_dir.display()
    );
    assert!(created_dir.join(PROJECT_FILE_NAME).is_file());

    // 2. Open an arbitrary local folder outside projects_dir
    let opened = conn
        .open_project(&arbitrary_dir, Some(&config_dir))
        .await
        .expect("open arbitrary local folder");
    assert_eq!(opened.title, "Summer Reel");
    let canonical_arbitrary = fs::canonicalize(&arbitrary_dir).expect("canonical arbitrary");
    assert_eq!(PathBuf::from(&opened.project_dir), canonical_arbitrary);

    // 3. List recent projects and verify most-recently-opened ordering
    let recent = conn
        .list_projects(Some(&config_dir))
        .await
        .expect("list recent projects");
    assert_eq!(recent.projects.len(), 2);
    assert_eq!(recent.projects[0].title, "Summer Reel");
    assert_eq!(recent.projects[1].title, "Launch Campaign");

    // 4. Switch back to the first project via zondad and sync ReadOnlyMirror + WebSocket
    let switched = conn
        .open_project(&created_dir, Some(&config_dir))
        .await
        .expect("switch recent project");
    assert_eq!(switched.title, "Launch Campaign");

    let mirror = ReadOnlyMirror::baseline(&conn, &created_dir)
        .await
        .expect("baseline read-only mirror");
    assert_eq!(mirror.project().title, "Launch Campaign");
    assert_eq!(mirror.revision(), switched.revision);

    let mut ws = conn
        .connect_ws(Some(&created_dir))
        .await
        .expect("connect authenticated websocket");
    let first_event = ws
        .next_event()
        .await
        .expect("ws stream open")
        .expect("decode hello event");
    assert!(
        matches!(first_event, WsEvent::Hello { .. }),
        "expected Hello ws event, got {first_event:?}"
    );
    let _ = ws.close().await;

    // 5. Adversarial: reject path traversal in open_project
    let bad = conn
        .open_project(Path::new("../escape-project"), Some(&config_dir))
        .await;
    assert!(bad.is_err(), "traversal path must be rejected");

    conn.shutdown().await.expect("shutdown spawned test daemon");
}
