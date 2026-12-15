use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_engine::{SnapshotKind, SnapshotMetadata};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn find_ael_binary() -> PathBuf {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ael");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local").join("bin").join("ael");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("ael binary not found in PATH or ~/.local/bin/ael");
}

fn copy_dir_filtered(src: &Path, dst: &Path, skip_dir_names: &[&str]) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if skip_dir_names.iter().any(|skip| *skip == name_str) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().expect("file type");
        if file_type.is_dir() {
            copy_dir_filtered(&src_path, &dst_path, skip_dir_names);
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).expect("copy file");
        }
    }
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .output()
        .expect("execute zonda binary")
}

#[test]
fn cli_snapshot_empty_ls_custom_auto_label_and_human_output() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("snap-edge");
    let proj_str = project_dir.to_string_lossy().to_string();

    let new_out = run_zonda(
        &["project", "new", "Snap Edge", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(new_out.status.success());

    // Empty ls (text and json).
    let ls_empty = run_zonda(
        &["snapshot", "ls", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(ls_empty.status.success());
    assert_eq!(String::from_utf8_lossy(&ls_empty.stdout).trim(), "No snapshots.");

    let ls_empty_json = run_zonda(
        &["snapshot", "ls", "--project", &proj_str, "--json"],
        &config_dir,
        &projects_dir,
    );
    assert!(ls_empty_json.status.success());
    let empty_list: Vec<SnapshotMetadata> =
        serde_json::from_slice(&ls_empty_json.stdout).expect("parse empty json list");
    assert!(empty_list.is_empty());

    // Missing both label and --auto fails cleanly.
    let missing_arg = run_zonda(
        &["snapshot", "create", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(!missing_arg.status.success());

    // Human-readable create output.
    let create_human = run_zonda(
        &["snapshot", "create", "Human Label", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(create_human.status.success());
    let stdout = String::from_utf8_lossy(&create_human.stdout);
    assert!(stdout.contains("Created named snapshot `snap-000001`"));
    assert!(stdout.contains("Human Label"));

    // Custom auto-labeled snapshot.
    let create_auto_custom = run_zonda(
        &[
            "snapshot",
            "create",
            "--auto",
            "AI turn: color balance",
            "--project",
            &proj_str,
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(create_auto_custom.status.success());
    let auto_meta: SnapshotMetadata =
        serde_json::from_slice(&create_auto_custom.stdout).expect("parse auto meta");
    assert_eq!(auto_meta.kind, SnapshotKind::Auto);
    assert_eq!(auto_meta.label, "AI turn: color balance");

    // Human-readable restore output.
    let restore_human = run_zonda(
        &["snapshot", "restore", "snap-000001", "--project", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(restore_human.status.success());
    let restore_stdout = String::from_utf8_lossy(&restore_human.stdout);
    assert!(restore_stdout.contains("Restored snapshot `snap-000001` -> revision 1"));
}

#[test]
fn ael_check_rejects_simulated_git_crate_import_in_engine() {
    let root = repo_root();
    let ael = find_ael_binary();
    let tmp = TempDir::new().expect("tempdir");
    let sim_root = tmp.path();

    fs::copy(root.join("Cargo.toml"), sim_root.join("Cargo.toml")).expect("copy Cargo.toml");
    copy_dir_filtered(&root.join(".ael"), &sim_root.join(".ael"), &[".gen"]);
    copy_dir_filtered(&root.join("crates"), &sim_root.join("crates"), &["target"]);

    let probe = sim_root.join("crates/zonda-engine/src/forbidden_git2_probe.rs");
    fs::write(&probe, "use git2::Repository;\n").expect("write git2 probe");

    let out = Command::new(&ael)
        .args(["check", "--no-daemon", "--root"])
        .arg(sim_root)
        .output()
        .expect("run ael check");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "ael check must reject git2 import in zonda-engine:\n{combined}"
    );
    assert!(
        combined.contains("arch/forbidden-dep"),
        "expected arch/forbidden-dep:\n{combined}"
    );
}
