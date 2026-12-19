//! `POST /v1/chats/agent-install`: installing an agent into Zonda's own folder, then reporting
//! whether it can be reached. A stand-in for npm provides the mock agent, so nothing is
//! downloaded and no real agent is launched.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use tempfile::TempDir;
use zonda_acp::{AgentProfileKind, find_mock_acp_binary};
use zondad::{
    ChatAgentInstallRequest, ChatAgentState, ChatAgentStatusRequest, ChatManager, DaemonClient,
    DaemonConfig, start_daemon,
};

fn ensure_mock_acp_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_acp_binary() {
            return found;
        }
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("crates/zondad sits two levels below workspace root");
        let status = Command::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(workspace_root)
            .status()
            .expect("build zonda-mock-acp binary");
        assert!(status.success());
        find_mock_acp_binary().expect("locate zonda-mock-acp")
    })
    .clone()
}

/// A stand-in for npm that "installs" the mock agent under the name the package provides.
fn npm_providing_mock_agent(dir: &Path, bin: &str) -> PathBuf {
    let mock = ensure_mock_acp_binary();
    let path = dir.join("fake-npm");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nmkdir -p node_modules/.bin\nprintf '#!/bin/sh\\nexec \"{}\" \"$@\"\\n' > node_modules/.bin/{bin}\nchmod +x node_modules/.bin/{bin}\n",
            mock.display()
        ),
    )
    .expect("write fake npm");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod fake npm");
    path
}

fn install_request(project_dir: &Path, profile: AgentProfileKind) -> ChatAgentInstallRequest {
    ChatAgentInstallRequest {
        project_dir: project_dir.to_string_lossy().into_owned(),
        profile,
    }
}

#[tokio::test]
async fn installing_an_agent_makes_it_ready_and_it_is_launched_from_zondas_folder() {
    let tmp = TempDir::new().expect("tempdir");
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).expect("project dir");
    let agents = tmp.path().join("agents");
    let chats = ChatManager::new()
        .with_agents_dir(agents.clone())
        .with_npm_program(npm_providing_mock_agent(tmp.path(), "claude-agent-acp"));

    let installed = chats
        .install_agent(
            &project,
            &install_request(&project, AgentProfileKind::ClaudeCode),
        )
        .await;
    let program = agents.join("claude-code/0.118.1/node_modules/.bin/claude-agent-acp");
    assert_eq!(installed.state, ChatAgentState::Ready, "{installed:?}");
    assert_eq!(installed.profile, AgentProfileKind::ClaudeCode);
    assert_eq!(installed.program, program.to_string_lossy());
    assert!(
        installed.agent_name.is_some(),
        "a ready agent reports its name"
    );
    assert_eq!(installed.package, None, "nothing is left to install");

    // A later check launches the same install, with no program named by the caller.
    let checked = chats
        .agent_status(
            &project,
            &ChatAgentStatusRequest {
                project_dir: project.to_string_lossy().into_owned(),
                profile: AgentProfileKind::ClaudeCode,
                program: None,
                args: None,
            },
        )
        .await;
    assert_eq!(checked.state, ChatAgentState::Ready, "{checked:?}");
    assert_eq!(checked.program, program.to_string_lossy());
}

#[tokio::test]
async fn installing_opencode_uses_its_platform_binary_and_reaches_ready() {
    let tmp = TempDir::new().expect("tempdir");
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).expect("project dir");
    let agents = tmp.path().join("agents");
    let mock = ensure_mock_acp_binary();

    let platform_pkg = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "cli-linux-x64-baseline"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "cli-linux-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "cli-darwin-arm64"
    } else {
        "cli-darwin-x64-baseline"
    };

    // Fake npm mimics `@opencode/cli --ignore-scripts`: a failing stub at `.bin/opencode` and the
    // real executable (here a wrapper around `zonda-mock-acp` that asserts the `acp` subcommand)
    // inside `node_modules/@opencode/<platform_pkg>/bin/opencode`.
    let fake_npm = tmp.path().join("fake-npm");
    fs::write(
        &fake_npm,
        format!(
            "#!/bin/sh\n\
             mkdir -p node_modules/.bin node_modules/@opencode/{platform_pkg}/bin\n\
             printf '#!/bin/sh\\necho \"postinstall script was not run\" >&2\\nexit 1\\n' > node_modules/.bin/opencode\n\
             chmod +x node_modules/.bin/opencode\n\
             printf '#!/bin/sh\\n[ \"$1\" = \"acp\" ] || exit 2\\nexec \"{}\"\\n' > node_modules/@opencode/{platform_pkg}/bin/opencode\n\
             chmod +x node_modules/@opencode/{platform_pkg}/bin/opencode\n",
            mock.display()
        ),
    )
    .expect("write fake npm");
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).expect("chmod fake npm");

    let chats = ChatManager::new()
        .with_agents_dir(agents.clone())
        .with_npm_program(fake_npm);

    let installed = chats
        .install_agent(
            &project,
            &install_request(&project, AgentProfileKind::OpenCode),
        )
        .await;
    let program = agents.join(format!(
        "opencode/2.6.4/node_modules/@opencode/{platform_pkg}/bin/opencode"
    ));
    assert_eq!(installed.state, ChatAgentState::Ready, "{installed:?}");
    assert_eq!(installed.profile, AgentProfileKind::OpenCode);
    assert_eq!(installed.program, program.to_string_lossy());
    assert!(installed.agent_name.is_some());
    assert_eq!(installed.package, None);

    let checked = chats
        .agent_status(
            &project,
            &ChatAgentStatusRequest {
                project_dir: project.to_string_lossy().into_owned(),
                profile: AgentProfileKind::OpenCode,
                program: None,
                args: None,
            },
        )
        .await;
    assert_eq!(checked.state, ChatAgentState::Ready, "{checked:?}");
    assert_eq!(checked.program, program.to_string_lossy());
}

#[tokio::test]
async fn a_missing_npm_and_a_failed_install_are_states_that_name_the_package() {
    let tmp = TempDir::new().expect("tempdir");
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).expect("project dir");

    let no_npm = ChatManager::new()
        .with_agents_dir(tmp.path().join("agents-a"))
        .with_npm_program(tmp.path().join("no-such-npm"));
    let missing = no_npm
        .install_agent(
            &project,
            &install_request(&project, AgentProfileKind::Codex),
        )
        .await;
    assert_eq!(missing.state, ChatAgentState::NpmMissing);
    assert_eq!(missing.program, "codex-acp");
    assert_eq!(
        missing.package.as_deref(),
        Some("@agentclientprotocol/codex-acp@2.16.1")
    );
    assert_eq!(missing.detail, None);

    let failing_npm = tmp.path().join("failing-npm");
    fs::write(
        &failing_npm,
        "#!/bin/sh\necho 'npm error network down' >&2\nexit 1\n",
    )
    .expect("write failing npm");
    fs::set_permissions(&failing_npm, fs::Permissions::from_mode(0o755)).expect("chmod");
    let broken = ChatManager::new()
        .with_agents_dir(tmp.path().join("agents-b"))
        .with_npm_program(failing_npm);
    let failed = broken
        .install_agent(
            &project,
            &install_request(&project, AgentProfileKind::Codex),
        )
        .await;
    assert_eq!(failed.state, ChatAgentState::InstallFailed);
    assert_eq!(
        failed.detail.as_deref(),
        Some("npm could not install @agentclientprotocol/codex-acp@2.16.1: npm error network down")
    );

    // Without a folder to install into, Zonda says so instead of guessing one.
    let nowhere = ChatManager::new()
        .install_agent(
            &project,
            &install_request(&project, AgentProfileKind::Codex),
        )
        .await;
    assert_eq!(nowhere.state, ChatAgentState::InstallFailed);
}

#[tokio::test]
async fn the_install_route_answers_with_a_status_and_guards_the_project_path() {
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
    let project = client
        .new_project("Install", Some(&tmp.path().join("install")), None, None)
        .await
        .expect("create project");

    // The mock agent ships with Zonda: asking to install it is answered, not acted on.
    let mock = client
        .chat_agent_install(&install_request(
            Path::new(&project.project_dir),
            AgentProfileKind::Mock,
        ))
        .await
        .expect("an install that cannot happen is a status, not a failed request");
    assert_eq!(mock.state, ChatAgentState::InstallFailed);
    assert_eq!(mock.package, None);
    assert!(
        !tmp.path().join("cfg/agents").exists(),
        "nothing was written for an agent Zonda does not install"
    );

    client
        .chat_agent_install(&install_request(
            Path::new("/tmp/../etc"),
            AgentProfileKind::Mock,
        ))
        .await
        .expect_err("a traversal path must be rejected");

    daemon.shutdown().await.expect("shutdown");
}
