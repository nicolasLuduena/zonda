use std::fs;
use std::path::PathBuf;

use fluent_bundle::FluentArgs;
use tempfile::TempDir;
use zonda_doc::{Project, init_project_in_dir};
use zonda_proto::{DiffKind, DiffOp, DocumentDiff};
use zonda_ui::daemon::{
    DAEMON_PROTOCOL_VERSION, DaemonConnection, DaemonPaths, DiscoveryRecord, ReadOnlyMirror,
    WsEvent,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::shell::LaunchConfig;

#[test]
fn launch_config_parses_extra_args_and_skips_double_dash() {
    let args: Vec<String> = [
        "--",
        "--runtime-dir",
        "/tmp/rt",
        "--config-dir",
        "/tmp/cfg",
        "--projects-dir",
        "/tmp/proj",
        "--locale",
        "es-AR",
        "--project",
        "/tmp/p1",
        "--new-project-name",
        "Spot 01",
        "--open-folder-path",
        "/tmp/ext",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    let cfg = LaunchConfig::from_extra_args(&args);
    assert_eq!(cfg.runtime_dir, Some(PathBuf::from("/tmp/rt")));
    assert_eq!(cfg.config_dir, Some(PathBuf::from("/tmp/cfg")));
    assert_eq!(cfg.projects_dir, Some(PathBuf::from("/tmp/proj")));
    assert_eq!(cfg.locale.as_deref(), Some("es-AR"));
    assert_eq!(cfg.project, Some(PathBuf::from("/tmp/p1")));
    assert_eq!(cfg.new_project_name.as_deref(), Some("Spot 01"));
    assert_eq!(cfg.open_folder_path, Some(PathBuf::from("/tmp/ext")));
}

#[test]
fn fluent_plural_rules_render_singular_and_plural_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");

    let mut one = FluentArgs::new();
    one.set("count", 1i64);
    let mut many = FluentArgs::new();
    many.set("count", 4i64);

    assert_eq!(catalog.lookup_args("switcher-projects-count", &one), "1 project");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &many), "4 projects");

    catalog.set_locale("es").expect("switch to es");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &one), "1 proyecto");
    assert_eq!(catalog.lookup_args("switcher-projects-count", &many), "4 proyectos");
}

#[test]
fn discovery_record_rejects_short_token_zero_pid_and_oversized_file() {
    let tmp = TempDir::new().expect("tempdir");

    // Short token (< 256 bits)
    let short_token = DiscoveryRecord {
        pid: 123,
        port: 9000,
        token: "deadbeef".to_string(),
        protocol_version: DAEMON_PROTOCOL_VERSION,
    };
    assert!(short_token.validate().is_err());

    // Zero PID
    let zero_pid = DiscoveryRecord {
        pid: 0,
        port: 9000,
        token: "a".repeat(64),
        protocol_version: DAEMON_PROTOCOL_VERSION,
    };
    assert!(zero_pid.validate().is_err());

    // Oversized daemon.json (> 16 KiB)
    let oversized = format!("{{\"pad\":\"{}\"}}", "x".repeat(32 * 1024));
    fs::write(tmp.path().join("daemon.json"), oversized).expect("write oversized discovery");
    assert!(DiscoveryRecord::read_from_dir(tmp.path()).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Group/world readable daemon.json (0644) must be rejected
        let valid_json = serde_json::to_string(&DiscoveryRecord {
            pid: 42,
            port: 9001,
            token: "a".repeat(64),
            protocol_version: DAEMON_PROTOCOL_VERSION,
        })
        .expect("serialize discovery");
        let insecure_dir = tmp.path().join("insecure");
        fs::create_dir_all(&insecure_dir).expect("mkdir insecure");
        let disc_path = insecure_dir.join("daemon.json");
        fs::write(&disc_path, &valid_json).expect("write discovery");
        fs::set_permissions(&disc_path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
        assert!(
            DiscoveryRecord::read_from_dir(&insecure_dir).is_err(),
            "world/group-readable daemon.json must be rejected"
        );

        // Symlinked runtime_dir must be rejected
        let symlink_rt = tmp.path().join("rt_link");
        std::os::unix::fs::symlink(&insecure_dir, &symlink_rt).expect("symlink runtime_dir");
        assert!(
            DiscoveryRecord::read_from_dir(&symlink_rt).is_err(),
            "symlinked runtime_dir must be rejected"
        );
    }
}

#[tokio::test]
async fn read_only_mirror_resyncs_over_http_on_ws_revision_gap() {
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
    let zondad_bin = target_profile.join(if cfg!(windows) { "zondad.exe" } else { "zondad" });
    if !zondad_bin.is_file() {
        return;
    }

    let tmp = TempDir::new().expect("tempdir");
    let proj_dir = tmp.path().join("proj");
    let (canonical_proj, _) =
        init_project_in_dir(&proj_dir, "Mirror Test", "2026-12-15T00:00:00Z").expect("init proj");

    let paths = DaemonPaths {
        runtime_dir: tmp.path().join("rt"),
        config_dir: tmp.path().join("cfg"),
        projects_dir: tmp.path().join("projects"),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn");
    let _ = conn
        .open_project(&canonical_proj, Some(&paths.config_dir))
        .await
        .expect("open project");

    // Seed a deliberately stale mirror with wrong revision & old title
    let stale_project = Project::new("Stale Title", "2026-12-15T00:00:00Z").expect("stale project");
    let mut mirror = ReadOnlyMirror::from_parts(canonical_proj.clone(), 99, stale_project);

    // Feed a gap event (`base_revision: 5 != local_revision: 99`) -> must resync from HTTP snapshot
    let gap_event = WsEvent::Diff {
        project_dir: canonical_proj.to_string_lossy().into_owned(),
        base_revision: 5,
        revision: 6,
        diff: DocumentDiff {
            base_revision: 5,
            revision: 6,
            kind: DiffKind::Commit,
            label: "gap test".to_string(),
            ops: vec![DiffOp::DeliverableRemoved {
                deliverable_id: "none".to_string(),
            }],
        },
    };

    let changed = mirror
        .reconcile_ws_event(&conn, &gap_event)
        .await
        .expect("reconcile gap");
    assert!(changed);
    assert_eq!(mirror.project().title, "Mirror Test");
    assert_eq!(mirror.revision(), 0);

    conn.shutdown().await.expect("shutdown daemon");
}
