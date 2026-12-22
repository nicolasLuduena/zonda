use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, INTERNALS_DIR_NAME, PROJECT_FILE_NAME,
    init_project_in_dir,
};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn run_zonda(args: &[&str], config_dir: Option<&Path>, projects_dir: Option<&Path>) -> Output {
    let mut cmd = Command::new(zonda_bin());
    cmd.args(args);
    // Isolate from developer's real HOME / XDG_CONFIG_HOME / ZONDA_* environment.
    cmd.env_remove("ZONDA_CONFIG_DIR");
    cmd.env_remove("ZONDA_PROJECTS_DIR");
    if let Some(dir) = config_dir {
        cmd.env("ZONDA_CONFIG_DIR", dir);
    }
    if let Some(dir) = projects_dir {
        cmd.env("ZONDA_PROJECTS_DIR", dir);
    }
    // Every test names its config directory, in the environment or as an argument.
    let config_dir = config_dir
        .or_else(|| {
            let flag = args.iter().position(|arg| *arg == "--config-dir")?;
            args.get(flag + 1).map(Path::new)
        })
        .expect("a config directory");
    cmd.env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"));
    cmd.output().expect("execute zonda binary")
}

fn read_registry(config_dir: &Path) -> Value {
    let path = config_dir.join("projects.json");
    let raw = fs::read_to_string(&path).expect("read projects.json");
    assert!(
        raw.ends_with('\n'),
        "projects.json must end with trailing newline"
    );
    serde_json::from_str(&raw).expect("valid projects.json")
}

#[test]
fn cli_project_new_default_root_and_ls_persists_registry_entry() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");

    // Empty registry before any project exists must list cleanly with exit 0.
    let empty_ls = run_zonda(&["project", "ls"], Some(&config_dir), Some(&projects_dir));
    assert!(
        empty_ls.status.success(),
        "empty zonda project ls should succeed: {}",
        String::from_utf8_lossy(&empty_ls.stderr)
    );

    // Create a new project under default projects root (overridden by ZONDA_PROJECTS_DIR).
    let out = run_zonda(
        &["project", "new", "Launch Campaign"],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert!(
        out.status.success(),
        "zonda project new failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let project_path = fs::canonicalize(projects_dir.join("Launch Campaign"))
        .expect("project directory created");
    assert!(project_path.join(PROJECT_FILE_NAME).is_file());
    assert!(project_path.join(INTERNALS_DIR_NAME).is_dir());

    let gitignore = fs::read_to_string(project_path.join(".gitignore")).expect("read .gitignore");
    assert!(
        gitignore.lines().any(|line| line.trim() == ".zonda/"),
        "project .gitignore must exclude .zonda/"
    );

    // Check Hybrid Project registry file structure (`path`, `title`, `last_opened`).
    let reg = read_registry(&config_dir);
    let entries = reg["projects"].as_array().expect("projects array");
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["path"].as_str(),
        Some(project_path.to_string_lossy().as_ref())
    );
    assert_eq!(entries[0]["title"].as_str(), Some("Launch Campaign"));
    let last_opened = entries[0]["last_opened"]
        .as_str()
        .expect("last_opened timestamp");
    assert!(
        last_opened.contains('T') && last_opened.ends_with('Z'),
        "expected RFC 3339 UTC timestamp, got: {last_opened}"
    );

    // `zonda project ls` outputs the registered project.
    let ls = run_zonda(&["project", "ls"], Some(&config_dir), Some(&projects_dir));
    assert!(ls.status.success());
    let stdout = String::from_utf8_lossy(&ls.stdout);
    assert!(stdout.contains("Launch Campaign"), "stdout:\n{stdout}");
    assert!(
        stdout.contains(project_path.to_string_lossy().as_ref()),
        "stdout:\n{stdout}"
    );
}

#[test]
fn cli_project_new_with_dir_flag_and_open_arbitrary_folder() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg-via-flag");
    let custom_dir = tmp.path().join("anywhere").join("custom-project");
    let external_dir = tmp.path().join("external-folder");

    // 1. Create using `--dir` and `--config-dir` CLI flags (no env vars).
    let cfg_str = config_dir.to_string_lossy().to_string();
    let custom_str = custom_dir.to_string_lossy().to_string();
    let new_out = run_zonda(
        &[
            "--config-dir",
            &cfg_str,
            "project",
            "new",
            "Custom Folder",
            "--dir",
            &custom_str,
        ],
        None,
        None,
    );
    assert!(
        new_out.status.success(),
        "zonda project new --dir failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );
    let canonical_custom = fs::canonicalize(&custom_dir).expect("custom dir created");
    assert!(canonical_custom.join(PROJECT_FILE_NAME).is_file());
    assert!(canonical_custom.join(INTERNALS_DIR_NAME).is_dir());

    // 2. Create another valid Zonda Project folder directly on disk, then open it via CLI.
    let (canonical_external, _) =
        init_project_in_dir(&external_dir, "External Cut", "2026-12-15T09:00:00Z")
            .expect("init external");
    let external_str = canonical_external.to_string_lossy().to_string();
    let open_out = run_zonda(
        &["--config-dir", &cfg_str, "project", "open", &external_str],
        None,
        None,
    );
    assert!(
        open_out.status.success(),
        "zonda project open failed: {}",
        String::from_utf8_lossy(&open_out.stderr)
    );

    let reg = read_registry(&config_dir);
    let entries = reg["projects"].as_array().expect("projects array");
    assert_eq!(entries.len(), 2);
    // Most recently opened project should be first.
    assert_eq!(
        entries[0]["path"].as_str(),
        Some(canonical_external.to_string_lossy().as_ref())
    );
    assert_eq!(entries[0]["title"].as_str(), Some("External Cut"));
    assert_eq!(
        entries[1]["path"].as_str(),
        Some(canonical_custom.to_string_lossy().as_ref())
    );

    // 3. Re-opening the first project updates order without duplicating the entry.
    let reopen_out = run_zonda(
        &[
            "--config-dir",
            &cfg_str,
            "project",
            "open",
            canonical_custom.to_string_lossy().as_ref(),
        ],
        None,
        None,
    );
    assert!(reopen_out.status.success());

    let reg2 = read_registry(&config_dir);
    let entries2 = reg2["projects"].as_array().expect("projects array");
    assert_eq!(entries2.len(), 2, "re-opening must not duplicate entry");
    assert_eq!(
        entries2[0]["path"].as_str(),
        Some(canonical_custom.to_string_lossy().as_ref())
    );

    // 4. `zonda project ls` lists both projects.
    let ls_out = run_zonda(&["--config-dir", &cfg_str, "project", "ls"], None, None);
    assert!(ls_out.status.success());
    let stdout = String::from_utf8_lossy(&ls_out.stdout);
    assert!(stdout.contains("Custom Folder"), "stdout:\n{stdout}");
    assert!(stdout.contains("External Cut"), "stdout:\n{stdout}");
}

#[test]
fn cli_rejects_path_traversal_and_untrusted_inputs_without_panicking() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let assert_clean_error = |out: &Output, label: &str| {
        assert!(
            !out.status.success(),
            "{label} should have failed, stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("panicked at"),
            "{label} must not panic, stderr:\n{stderr}"
        );
        assert!(
            !stderr.trim().is_empty(),
            "{label} should print a structured error message to stderr"
        );
    };

    // 1. Path traversal in project name.
    let out = run_zonda(
        &["project", "new", "../escaped"],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "new ../escaped");
    assert!(!tmp.path().join("escaped").exists());

    // 2. Path traversal in `--dir`.
    let bad_dir = tmp.path().join("sub").join("..").join("escaped-dir");
    let bad_dir_str = bad_dir.to_string_lossy().to_string();
    let out = run_zonda(
        &["project", "new", "SafeName", "--dir", &bad_dir_str],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "new --dir with ..");

    // 3. Path traversal in `open`.
    let valid_dir = tmp.path().join("valid-proj");
    init_project_in_dir(&valid_dir, "Valid", "2026-12-15T10:00:00Z").expect("init");
    let traversal_open: PathBuf = valid_dir.join("..").join("valid-proj");
    let out = run_zonda(
        &[
            "project",
            "open",
            traversal_open.to_string_lossy().as_ref(),
        ],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "open with ..");

    // 4. Malformed zonda.json.
    let malformed_dir = tmp.path().join("malformed");
    fs::create_dir_all(&malformed_dir).expect("mkdir");
    fs::write(malformed_dir.join(PROJECT_FILE_NAME), b"{broken").expect("write");
    let out = run_zonda(
        &["project", "open", malformed_dir.to_string_lossy().as_ref()],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "open malformed zonda.json");

    // 5. Oversized zonda.json.
    let huge_dir = tmp.path().join("huge");
    fs::create_dir_all(&huge_dir).expect("mkdir");
    fs::write(
        huge_dir.join(PROJECT_FILE_NAME),
        vec![b' '; DEFAULT_MAX_JSON_BYTES + 1],
    )
    .expect("write huge");
    let out = run_zonda(
        &["project", "open", huge_dir.to_string_lossy().as_ref()],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "open oversized zonda.json");

    // 6. Deeply nested zonda.json.
    let deep_dir = tmp.path().join("deep");
    fs::create_dir_all(&deep_dir).expect("mkdir");
    let mut deep = Vec::new();
    deep.extend(std::iter::repeat_n(b'[', DEFAULT_MAX_JSON_DEPTH + 10));
    deep.extend(std::iter::repeat_n(b']', DEFAULT_MAX_JSON_DEPTH + 10));
    fs::write(deep_dir.join(PROJECT_FILE_NAME), deep).expect("write deep");
    let out = run_zonda(
        &["project", "open", deep_dir.to_string_lossy().as_ref()],
        Some(&config_dir),
        Some(&projects_dir),
    );
    assert_clean_error(&out, "open deeply nested zonda.json");

    // 7. Corrupted / deeply nested projects.json registry on `ls`.
    let bad_cfg = tmp.path().join("bad-cfg");
    fs::create_dir_all(&bad_cfg).expect("mkdir");
    let mut deep_reg = Vec::new();
    deep_reg.extend(std::iter::repeat_n(b'{', DEFAULT_MAX_JSON_DEPTH + 10));
    deep_reg.extend(std::iter::repeat_n(b'}', DEFAULT_MAX_JSON_DEPTH + 10));
    fs::write(bad_cfg.join("projects.json"), deep_reg).expect("write deep registry");
    let out = run_zonda(&["project", "ls"], Some(&bad_cfg), Some(&projects_dir));
    assert_clean_error(&out, "ls deeply nested projects.json");
}
