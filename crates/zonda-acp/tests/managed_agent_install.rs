//! Installing an agent into Zonda's own folder, with a stand-in for npm so nothing is downloaded.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentInstallError, AgentProfile, AgentProfileKind, install_managed_agent,
    managed_agent_package, managed_agent_program,
};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Writes an executable shell script that stands in for npm and returns its path.
fn fake_npm(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-npm");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake npm");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake npm");
    path
}

/// A fake npm that records its arguments and working folder, then provides `bin`.
fn providing_npm(dir: &Path, bin: &str) -> PathBuf {
    let record = dir.join("npm-call");
    fake_npm(
        dir,
        &format!(
            "{{ pwd; cat package.json; printf '%s\\n' \"$@\"; }} > '{record}'\n\
             mkdir -p node_modules/.bin\n\
             printf '#!/bin/sh\\n' > node_modules/.bin/{bin}\n\
             chmod +x node_modules/.bin/{bin}",
            record = record.display(),
        ),
    )
}

#[tokio::test]
async fn an_install_runs_npm_once_in_a_staging_folder_and_then_wins_over_path() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let npm = providing_npm(tmp.path(), "claude-agent-acp");
    let kind = AgentProfileKind::ClaudeCode;

    assert_eq!(managed_agent_program(&agents, kind), None);

    let program = install_managed_agent(&agents, kind, Some(&npm), TIMEOUT)
        .await
        .expect("install");
    assert_eq!(
        program,
        agents.join("claude-code/0.118.1/node_modules/.bin/claude-agent-acp")
    );
    assert!(program.is_file());
    assert_eq!(managed_agent_program(&agents, kind), Some(program.clone()));

    // npm ran in a staging folder with its own manifest, was given the pinned release, and
    // was told not to run install scripts.
    let record = fs::read_to_string(tmp.path().join("npm-call")).expect("npm was called");
    let mut lines = record.lines();
    let cwd = lines.next().expect("cwd line");
    assert!(
        cwd.contains("/agents/claude-code/.staging-0.118.1-"),
        "npm ran in {cwd}"
    );
    assert_eq!(
        lines.next(),
        Some("{\"name\":\"zonda-managed-agent\",\"private\":true}")
    );
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            "install",
            "@agentclientprotocol/claude-agent-acp@0.118.1",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
        ]
    );

    // Only the finished install is left behind.
    let left: Vec<String> = fs::read_dir(agents.join("claude-code"))
        .expect("kind dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(left, ["0.118.1"]);

    // The installed release is what Zonda launches from now on.
    let profile = AgentProfile::for_kind_in(kind, Some(&agents)).expect("profile");
    assert_eq!(profile.program, program);
    assert_eq!(profile.locate_program(), Some(program.clone()));

    // Installing again finds it and does not call npm.
    fs::remove_file(tmp.path().join("npm-call")).expect("forget the first call");
    let again = install_managed_agent(&agents, kind, Some(&npm), TIMEOUT)
        .await
        .expect("second install");
    assert_eq!(again, program);
    assert!(!tmp.path().join("npm-call").exists());
}

#[tokio::test]
async fn gemini_is_launched_from_its_install_with_the_acp_flag() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let npm = providing_npm(tmp.path(), "gemini");

    let program = install_managed_agent(&agents, AgentProfileKind::GeminiCli, Some(&npm), TIMEOUT)
        .await
        .expect("install");
    let profile =
        AgentProfile::for_kind_in(AgentProfileKind::GeminiCli, Some(&agents)).expect("profile");
    assert_eq!(profile.program, program);
    assert_eq!(profile.args, ["--acp"]);
}

#[tokio::test]
async fn a_failed_npm_is_quoted_and_leaves_nothing_behind() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let npm = fake_npm(
        tmp.path(),
        "mkdir -p node_modules/.bin\n\
         echo 'npm error code E404' >&2\n\
         echo 'npm error 404 Not Found' >&2\n\
         exit 1",
    );

    let err = install_managed_agent(&agents, AgentProfileKind::Codex, Some(&npm), TIMEOUT)
        .await
        .expect_err("npm failed");
    assert_eq!(
        err.to_string(),
        "npm could not install @agentclientprotocol/codex-acp@2.16.1: \
         npm error code E404 · npm error 404 Not Found"
    );
    assert_eq!(
        managed_agent_program(&agents, AgentProfileKind::Codex),
        None
    );
    assert_eq!(
        fs::read_dir(agents.join("codex"))
            .expect("kind dir")
            .count(),
        0,
        "the staging folder is removed"
    );
}

#[tokio::test]
async fn a_package_without_its_executable_is_not_an_install() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let npm = fake_npm(tmp.path(), "mkdir -p node_modules");

    let err = install_managed_agent(&agents, AgentProfileKind::Codex, Some(&npm), TIMEOUT)
        .await
        .expect_err("nothing provided codex-acp");
    assert!(
        matches!(
            err,
            AgentInstallError::BinMissing {
                bin: "codex-acp",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    assert_eq!(
        managed_agent_program(&agents, AgentProfileKind::Codex),
        None
    );
}

#[tokio::test]
async fn an_install_replaces_older_releases_and_abandoned_staging_folders() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let kind_dir = agents.join("codex");
    fs::create_dir_all(kind_dir.join("1.0.0/node_modules/.bin")).expect("old release");
    fs::create_dir_all(kind_dir.join(".staging-2.16.1-1")).expect("abandoned staging");
    // A leftover folder for the pinned release without its executable is not an install.
    fs::create_dir_all(kind_dir.join("2.16.1/node_modules")).expect("broken release");
    let npm = providing_npm(tmp.path(), "codex-acp");

    let program = install_managed_agent(&agents, AgentProfileKind::Codex, Some(&npm), TIMEOUT)
        .await
        .expect("install");
    assert!(program.is_file());
    let left: Vec<String> = fs::read_dir(&kind_dir)
        .expect("kind dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(left, ["2.16.1"]);
}

#[tokio::test]
async fn an_npm_that_hangs_is_stopped_at_the_timeout() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");
    let npm = fake_npm(tmp.path(), "exec sleep 30");

    let started = std::time::Instant::now();
    let err = install_managed_agent(
        &agents,
        AgentProfileKind::Codex,
        Some(&npm),
        Duration::from_millis(300),
    )
    .await
    .expect_err("timed out");
    assert!(
        matches!(err, AgentInstallError::TimedOut { .. }),
        "unexpected error: {err}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        managed_agent_program(&agents, AgentProfileKind::Codex),
        None
    );
}

#[tokio::test]
async fn a_missing_npm_and_the_mock_agent_are_named_as_such() {
    let tmp = TempDir::new().expect("tempdir");
    let agents = tmp.path().join("agents");

    let no_npm = install_managed_agent(
        &agents,
        AgentProfileKind::ClaudeCode,
        Some(&tmp.path().join("no-such-npm")),
        TIMEOUT,
    )
    .await
    .expect_err("npm is not there");
    assert!(
        matches!(no_npm, AgentInstallError::NpmNotFound),
        "unexpected error: {no_npm}"
    );

    let mock = install_managed_agent(&agents, AgentProfileKind::Mock, None, TIMEOUT)
        .await
        .expect_err("the mock agent ships with Zonda");
    assert!(
        matches!(mock, AgentInstallError::NotInstallable),
        "unexpected error: {mock}"
    );
}

#[test]
fn every_real_agent_has_a_pinned_release() {
    for kind in [
        AgentProfileKind::ClaudeCode,
        AgentProfileKind::GeminiCli,
        AgentProfileKind::Codex,
    ] {
        let package = managed_agent_package(kind).expect("pinned package");
        let spec = package.spec();
        let (name, version) = spec.rsplit_once('@').expect("name@version");
        assert_eq!(name, package.npm_package);
        assert!(
            version.split('.').count() == 3
                && version.chars().all(|c| c.is_ascii_digit() || c == '.'),
            "{spec} is not pinned to an exact release"
        );
    }
    assert_eq!(managed_agent_package(AgentProfileKind::Mock), None);
}
