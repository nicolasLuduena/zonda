//! `POST /v1/chats/agent-status`: whether an agent can be reached, found by launching it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use tempfile::TempDir;
use zonda_acp::{AgentProfileKind, find_mock_acp_binary};
use zondad::{
    ChatAgentState, ChatAgentStatusRequest, DaemonClient, DaemonConfig, DaemonError, start_daemon,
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

fn status_request(
    project_dir: &str,
    program: Option<&str>,
    args: Option<&[&str]>,
) -> ChatAgentStatusRequest {
    ChatAgentStatusRequest {
        project_dir: project_dir.to_string(),
        profile: AgentProfileKind::Mock,
        program: program.map(ToOwned::to_owned),
        args: args.map(|list| list.iter().map(|arg| (*arg).to_string()).collect()),
    }
}

#[tokio::test]
async fn agent_status_reports_ready_not_installed_and_failed_with_the_agents_own_words() {
    let mock_bin = ensure_mock_acp_binary();
    let mock_bin_str = mock_bin.to_string_lossy().into_owned();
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
        .new_project("Status", Some(&tmp.path().join("status")), None, None)
        .await
        .expect("create project");
    let dir = project.project_dir.as_str();

    // An agent that launches and completes the handshake is ready, and names itself.
    let ready = client
        .chat_agent_status(&status_request(dir, Some(&mock_bin_str), None))
        .await
        .expect("status of the mock agent");
    assert_eq!(ready.state, ChatAgentState::Ready);
    assert_eq!(ready.profile, AgentProfileKind::Mock);
    assert_eq!(ready.program, mock_bin_str);
    assert!(ready.agent_name.is_some(), "a ready agent reports its name");
    assert_eq!(ready.detail, None);

    // A program that is not on this machine is "not installed", not an error.
    let missing = client
        .chat_agent_status(&status_request(
            dir,
            Some("zonda-no-such-agent-program"),
            None,
        ))
        .await
        .expect("a missing agent is a status, not a failed request");
    assert_eq!(missing.state, ChatAgentState::NotInstalled);
    assert_eq!(missing.program, "zonda-no-such-agent-program");
    assert_eq!(missing.detail, None);

    // A program that starts but is not an agent fails, quoting what it wrote on the way out.
    #[cfg(unix)]
    {
        let failed = client
            .chat_agent_status(&status_request(
                dir,
                Some("sh"),
                Some(&["-c", "echo \"error: unknown option '--acp'\" >&2; exit 1"]),
            ))
            .await
            .expect("a failing agent is a status, not a failed request");
        assert_eq!(failed.state, ChatAgentState::Failed);
        assert_eq!(
            failed.detail.as_deref(),
            Some("`sh` exited before it was ready: error: unknown option '--acp'")
        );
    }

    // Checking an agent leaves no chat thread behind.
    let threads = client
        .list_chat_threads(Path::new(dir))
        .await
        .expect("list threads");
    assert!(threads.threads.is_empty());

    // The project path goes through the same guards as every other chat route.
    let traversal = client
        .chat_agent_status(&status_request("/tmp/../etc", Some(&mock_bin_str), None))
        .await
        .expect_err("a traversal path must be rejected");
    assert!(
        matches!(
            traversal,
            DaemonError::HttpStatus {
                status: 400..=404,
                ..
            }
        ),
        "unexpected error: {traversal:?}"
    );

    daemon.shutdown().await.expect("shutdown");
}
