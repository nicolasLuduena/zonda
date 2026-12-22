use std::fs;
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

#[test]
fn cli_works_without_home_env_when_config_dir_and_explicit_paths_are_given() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let project_dir = tmp.path().join("explicit-project");

    let run_hermetic = |args: &[&str]| {
        Command::new(zonda_bin())
            .args(args)
            .env_remove("HOME")
            .env_remove("USERPROFILE")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("ZONDA_CONFIG_DIR")
            // The runtime directory then falls back to the config directory.
            .env_remove("ZONDA_RUNTIME_DIR")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("ZONDA_PROJECTS_DIR")
            .output()
            .expect("run zonda without HOME")
    };

    let cfg = config_dir.to_string_lossy().to_string();
    let dir = project_dir.to_string_lossy().to_string();

    // `ls` works without HOME or projects_dir.
    let ls_empty = run_hermetic(&["--config-dir", &cfg, "project", "ls"]);
    assert!(
        ls_empty.status.success(),
        "ls without HOME failed: {}",
        String::from_utf8_lossy(&ls_empty.stderr)
    );

    // Pre-seed `.gitignore` without trailing newline to verify preservation & clean append.
    fs::create_dir_all(&project_dir).expect("mkdir");
    fs::write(project_dir.join(".gitignore"), "*.tmp").expect("write .gitignore");

    // `new --dir` works without HOME.
    let created = run_hermetic(&[
        "--config-dir",
        &cfg,
        "project",
        "new",
        "Hermetic Cut",
        "--dir",
        &dir,
    ]);
    assert!(
        created.status.success(),
        "new --dir without HOME failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );

    let gitignore = fs::read_to_string(project_dir.join(".gitignore")).expect("read .gitignore");
    assert_eq!(gitignore, "*.tmp\n.zonda/\n");

    // `open` works without HOME.
    let opened = run_hermetic(&["--config-dir", &cfg, "project", "open", &dir]);
    assert!(
        opened.status.success(),
        "open without HOME failed: {}",
        String::from_utf8_lossy(&opened.stderr)
    );

    // `ls --json` returns valid JSON matching the registry.
    let ls_json = run_hermetic(&["--config-dir", &cfg, "project", "ls", "--json"]);
    assert!(ls_json.status.success());
    let parsed: Value =
        serde_json::from_slice(&ls_json.stdout).expect("valid JSON from project ls --json");
    assert_eq!(parsed["schema_version"].as_u64(), Some(1));
    assert_eq!(
        parsed["projects"][0]["title"].as_str(),
        Some("Hermetic Cut")
    );
}

#[test]
fn cli_rejects_directory_named_projects_json() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    fs::create_dir_all(config_dir.join("projects.json")).expect("mkdir projects.json");

    let out = Command::new(zonda_bin())
        .args(["project", "ls"])
        .env("ZONDA_CONFIG_DIR", &config_dir)
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
        .output()
        .expect("run zonda");

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("expected a regular file"),
        "stderr:\n{stderr}"
    );
    assert!(!stderr.contains("panicked at"));
}

#[test]
fn project_new_does_not_write_to_disk_when_registry_fails_to_load() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let explicit_dir = tmp.path().join("explicit-dir");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::write(config_dir.join("projects.json"), b"{malformed").expect("write bad registry");

    // 1. Default projects root: fails without creating project folder or zonda.json.
    let out_root = Command::new(zonda_bin())
        .args(["project", "new", "Retryable"])
        .env("ZONDA_CONFIG_DIR", &config_dir)
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
        .env("ZONDA_PROJECTS_DIR", &projects_dir)
        .output()
        .expect("run zonda project new");
    assert!(!out_root.status.success());
    assert!(
        !projects_dir.join("Retryable").exists(),
        "project folder must not be created when registry fails to load"
    );

    // 2. Explicit `--dir`: fails without creating target directory or zonda.json.
    let out_dir = Command::new(zonda_bin())
        .args([
            "project",
            "new",
            "Retryable Explicit",
            "--dir",
            explicit_dir.to_string_lossy().as_ref(),
        ])
        .env("ZONDA_CONFIG_DIR", &config_dir)
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
        .output()
        .expect("run zonda project new --dir");
    assert!(!out_dir.status.success());
    assert!(
        !explicit_dir.exists(),
        "--dir target must not be created when registry fails to load"
    );

    // 3. Once the broken registry is fixed/removed, retrying `project new` succeeds cleanly.
    fs::remove_file(config_dir.join("projects.json")).expect("remove bad registry");
    let retry = Command::new(zonda_bin())
        .args(["project", "new", "Retryable"])
        .env("ZONDA_CONFIG_DIR", &config_dir)
        .env("ZONDA_RUNTIME_DIR", tmp.path().join("runtime"))
        .env("ZONDA_PROJECTS_DIR", &projects_dir)
        .output()
        .expect("retry zonda project new");
    assert!(
        retry.status.success(),
        "retry after fixing registry should succeed: {}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert!(projects_dir.join("Retryable").join("zonda.json").is_file());
}
