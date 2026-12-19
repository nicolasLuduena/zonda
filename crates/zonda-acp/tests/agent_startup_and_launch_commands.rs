//! How an agent is launched, and what Zonda reports when the launch does not reach a session.

use std::path::PathBuf;

use zonda_acp::{AcpError, AcpSession, AgentProfile, AgentProfileKind, find_program_on_path};

/// A profile that runs `script` under `sh`, standing in for an agent that fails at startup.
#[cfg(unix)]
fn sh_profile(script: &str) -> AgentProfile {
    AgentProfile::custom(
        AgentProfileKind::ClaudeCode,
        PathBuf::from("sh"),
        vec!["-c".to_string(), script.to_string()],
    )
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_that_exits_at_startup_is_reported_with_what_it_wrote_to_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let profile = sh_profile("echo \"error: unknown option '--acp'\" >&2; exit 1");

    let err = AcpSession::spawn(&profile, dir.path(), Vec::new())
        .await
        .expect_err("an agent that exits before the handshake cannot yield a session");

    let AcpError::AgentExited { program, detail } = &err else {
        panic!("expected AgentExited, got: {err:?}");
    };
    assert_eq!(program, &PathBuf::from("sh"));
    assert_eq!(detail, "error: unknown option '--acp'");
    assert_eq!(
        err.to_string(),
        "`sh` exited before it was ready: error: unknown option '--acp'"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn startup_failure_detail_keeps_the_last_lines_and_drops_terminal_escapes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let profile =
        sh_profile("printf 'one\\ntwo\\n\\033[31mthree\\033[0m\\n\\nfour\\n' >&2; exit 2");

    let err = AcpSession::spawn(&profile, dir.path(), Vec::new())
        .await
        .expect_err("startup must fail");

    let AcpError::AgentExited { detail, .. } = &err else {
        panic!("expected AgentExited, got: {err:?}");
    };
    assert_eq!(detail, "two · three · four");
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_that_exits_silently_says_so() {
    let dir = tempfile::tempdir().expect("tempdir");
    let profile = sh_profile("exit 3");

    let err = AcpSession::spawn(&profile, dir.path(), Vec::new())
        .await
        .expect_err("startup must fail");

    let AcpError::AgentExited { detail, .. } = &err else {
        panic!("expected AgentExited, got: {err:?}");
    };
    assert_eq!(detail, "it wrote no error output");
}

#[cfg(unix)]
#[tokio::test]
async fn a_long_stderr_excerpt_is_cut_short() {
    let dir = tempfile::tempdir().expect("tempdir");
    let profile = sh_profile("head -c 20000 /dev/zero | tr '\\0' 'x' >&2; exit 1");

    let err = AcpSession::spawn(&profile, dir.path(), Vec::new())
        .await
        .expect_err("startup must fail");

    let AcpError::AgentExited { detail, .. } = &err else {
        panic!("expected AgentExited, got: {err:?}");
    };
    assert_eq!(
        detail.chars().count(),
        401,
        "400 characters and an ellipsis"
    );
    assert!(detail.ends_with('…'));
}

#[test]
fn real_agents_launch_through_the_programs_that_speak_the_protocol() {
    // Claude Code and Codex are driven through adapters; `claude --acp` and `codex acp` do not
    // exist. Gemini CLI speaks the protocol itself under `--acp`, and OpenCode under `acp`.
    let claude = AgentProfile::for_kind(AgentProfileKind::ClaudeCode).expect("claude profile");
    let claude_program = claude.program.to_string_lossy().into_owned();
    assert!(
        ["claude-agent-acp", "claude-code-acp"].contains(&claude_program.as_str()),
        "unexpected Claude Code launcher: {claude_program}"
    );
    assert!(claude.args.is_empty());

    let gemini = AgentProfile::for_kind(AgentProfileKind::GeminiCli).expect("gemini profile");
    assert_eq!(gemini.program, PathBuf::from("gemini"));
    assert_eq!(gemini.args, vec!["--acp".to_string()]);

    let codex = AgentProfile::for_kind(AgentProfileKind::Codex).expect("codex profile");
    assert_eq!(codex.program, PathBuf::from("codex-acp"));
    assert!(codex.args.is_empty());

    let opencode = AgentProfile::for_kind(AgentProfileKind::OpenCode).expect("opencode profile");
    assert_eq!(opencode.program, PathBuf::from("opencode"));
    assert_eq!(opencode.args, vec!["acp".to_string()]);
    assert!(opencode.validate().is_ok());
    assert_eq!(AgentProfileKind::OpenCode.as_str(), "opencode");
    assert_eq!(
        "opencode".parse::<AgentProfileKind>().expect("parse opencode"),
        AgentProfileKind::OpenCode
    );
    let unknown_err = "unknown"
        .parse::<AgentProfileKind>()
        .expect_err("unknown profile must fail");
    assert!(
        unknown_err.to_string().contains("opencode"),
        "invalid profile error should list opencode: {unknown_err}"
    );
    let wire = serde_json::to_string(&AgentProfileKind::OpenCode).expect("serialize opencode");
    assert_eq!(wire, "\"opencode\"");
    assert_eq!(
        serde_json::from_str::<AgentProfileKind>(&wire).expect("deserialize opencode"),
        AgentProfileKind::OpenCode
    );
}

#[test]
fn locate_program_tells_installed_from_missing() {
    let missing = AgentProfile::custom(
        AgentProfileKind::Codex,
        PathBuf::from("zonda-no-such-agent-program"),
        Vec::new(),
    );
    assert_eq!(missing.locate_program(), None);
    assert_eq!(find_program_on_path("zonda-no-such-agent-program"), None);

    let missing_path = AgentProfile::custom(
        AgentProfileKind::Codex,
        PathBuf::from("/zonda-no-such-dir/agent"),
        Vec::new(),
    );
    assert_eq!(missing_path.locate_program(), None);

    #[cfg(unix)]
    {
        let sh = AgentProfile::custom(AgentProfileKind::Codex, PathBuf::from("sh"), Vec::new());
        let found = sh.locate_program().expect("sh is on PATH");
        assert!(found.is_absolute() && found.is_file());
    }
}
