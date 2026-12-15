use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, load_project_dir,
    save_project_dir,
};
use zonda_proto::{Command as ProtoCommand, DiffKind, DocumentDiff, Transaction};
use zondad::{DISCOVERY_FILE_NAME, DiscoveryInfo};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn run_zonda_isolated(
    args: &[&str],
    runtime_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_RUNTIME_DIR", runtime_dir)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .output()
        .expect("execute zonda binary")
}

#[test]
fn cli_auto_spawns_zondad_in_isolated_runtime_dir_and_executes_project_tx_undo_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("isolated-runtime");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("daemon-backed-project");
    let proj_str = project_dir.to_string_lossy().to_string();

    assert!(
        !runtime_dir.join(DISCOVERY_FILE_NAME).exists(),
        "discovery file must not exist before first CLI command"
    );

    // 1. First CLI command auto-spawns zondad and creates the project.
    let new_out = run_zonda_isolated(
        &["project", "new", "Daemon Cut", "--dir", &proj_str],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "zonda project new failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&new_out.stdout),
        String::from_utf8_lossy(&new_out.stderr)
    );

    // Discovery file must now exist with 0600 permissions inside 0700 runtime dir.
    let discovery1 = DiscoveryInfo::read_from_dir(&runtime_dir).expect("read auto-spawned daemon.json");
    assert!(discovery1.pid > 0);
    assert!(discovery1.port > 0);
    assert!(discovery1.token.len() >= 64);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(runtime_dir.join(DISCOVERY_FILE_NAME))
            .expect("daemon.json metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
    }

    // 2. Subsequent CLI commands reuse the same live daemon instance (same PID & token).
    let ls_out = run_zonda_isolated(
        &["project", "ls", "--json"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(ls_out.status.success());
    let ls_stdout = String::from_utf8_lossy(&ls_out.stdout);
    assert!(ls_stdout.contains("Daemon Cut"), "ls stdout:\n{ls_stdout}");

    let discovery2 = DiscoveryInfo::read_from_dir(&runtime_dir).expect("read daemon.json after ls");
    assert_eq!(
        discovery2.pid, discovery1.pid,
        "subsequent CLI commands must reuse the live zondad instance"
    );
    assert_eq!(discovery2.token, discovery1.token);

    // 3. Seed a composition and dispatch tx apply / undo / redo through zondad.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    project.compositions.insert(
        "c1".to_string(),
        Composition {
            id: "c1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "p1".to_string(),
                    name: "Page 1".to_string(),
                    width: 64,
                    height: 64,
                    background: ColorRgba::from_u8(10, 20, 30, 255),
                    layers: vec![],
                }],
            },
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");

    let tx = Transaction::single(
        "Create deliverable via daemon",
        ProtoCommand::CreateDeliverable {
            deliverable: Deliverable {
                id: "d1".to_string(),
                name: "Poster".to_string(),
                composition_id: "c1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        },
    )
    .expect("tx");
    let tx_json = tx.to_json_pretty().expect("serialize tx");

    let tx_out = run_zonda_isolated(
        &[
            "tx",
            "apply",
            "--project",
            &proj_str,
            "--inline",
            &tx_json,
            "--json",
        ],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        tx_out.status.success(),
        "zonda tx apply failed:\nstderr:\n{}",
        String::from_utf8_lossy(&tx_out.stderr)
    );
    let diff1 = DocumentDiff::from_json_bytes(&tx_out.stdout).expect("parse commit diff");
    assert_eq!((diff1.base_revision, diff1.revision, diff1.kind), (0, 1, DiffKind::Commit));

    let undo_out = run_zonda_isolated(
        &["undo", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(undo_out.status.success());
    let diff2 = DocumentDiff::from_json_bytes(&undo_out.stdout).expect("parse undo diff");
    assert_eq!((diff2.base_revision, diff2.revision, diff2.kind), (1, 2, DiffKind::Undo));

    let redo_out = run_zonda_isolated(
        &["redo", "--project", &proj_str, "--json"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(redo_out.status.success());
    let diff3 = DocumentDiff::from_json_bytes(&redo_out.stdout).expect("parse redo diff");
    assert_eq!((diff3.base_revision, diff3.revision, diff3.kind), (2, 3, DiffKind::Redo));

    // Cleanly stop the auto-spawned daemon via CLI.
    let stop_out = run_zonda_isolated(
        &["daemon", "stop"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        stop_out.status.success(),
        "zonda daemon stop failed:\nstderr:\n{}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
}

#[test]
fn cli_recovers_from_stale_discovery_file_by_spawning_fresh_daemon() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("stale-rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    fs::create_dir_all(&runtime_dir).expect("mkdir runtime_dir");
    // Write a stale discovery file pointing to an unused port and dead PID.
    fs::write(
        runtime_dir.join(DISCOVERY_FILE_NAME),
        r#"{"pid":999999,"port":1,"token":"0000000000000000000000000000000000000000000000000000000000000000","protocol_version":1}"#,
    )
    .expect("write stale daemon.json");

    let ls_out = run_zonda_isolated(
        &["project", "ls"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
    assert!(
        ls_out.status.success(),
        "CLI must recover from stale daemon.json and auto-spawn zondad:\nstderr:\n{}",
        String::from_utf8_lossy(&ls_out.stderr)
    );

    let live = DiscoveryInfo::read_from_dir(&runtime_dir).expect("read refreshed daemon.json");
    assert_ne!(live.pid, 999999);
    assert_ne!(live.port, 1);

    let _ = run_zonda_isolated(
        &["daemon", "stop"],
        &runtime_dir,
        &config_dir,
        &projects_dir,
    );
}
