use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, StopReason, TurnStatus, find_mock_acp_binary,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, DaemonError, DocumentMirror,
    WsServerMessage, start_daemon,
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

#[tokio::test]
async fn duplicate_thread_empty_prompt_project_ws_isolation_and_failed_turn_recovery() {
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
    let proj_a = client
        .new_project("Proj A", Some(&tmp.path().join("proj-a")), None, None)
        .await
        .expect("create proj A");
    let proj_b = client
        .new_project("Proj B", Some(&tmp.path().join("proj-b")), None, None)
        .await
        .expect("create proj B");

    // Start thread on Proj A and verify duplicate start returns 409 Conflict.
    let start_req = ChatStartRequest {
        project_dir: proj_a.project_dir.clone(),
        profile: AgentProfileKind::Mock,
        thread_id: Some("dup-thread".to_string()),
        title: None,
        program: Some(mock_bin_str.clone()),
        args: None,
    };
    client
        .start_chat_thread(&start_req)
        .await
        .expect("first start succeeds");
    let dup_err = client
        .start_chat_thread(&start_req)
        .await
        .expect_err("duplicate thread_id must fail with 409");
    assert!(matches!(
        dup_err,
        DaemonError::HttpStatus { status: 409, .. }
    ));

    // Whitespace prompt rejected with 400 Bad Request.
    let empty_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a.project_dir.clone(),
            thread_id: "dup-thread".to_string(),
            prompt: "   \n\t ".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect_err("empty prompt must fail with 400");
    assert!(matches!(
        empty_err,
        DaemonError::HttpStatus { status: 400, .. }
    ));

    // WS subscribed ONLY to Proj A must not receive AgentEvents from Proj B, and DocumentMirror
    // ignores AgentEvent without disturbing document revision.
    let mut ws_a = client
        .connect_ws(Some(Path::new(&proj_a.project_dir)))
        .await
        .expect("connect WS for proj A");
    let _ = ws_a.next_message().await;

    let mut mirror_a = DocumentMirror::baseline(&client, Path::new(&proj_a.project_dir))
        .await
        .expect("baseline mirror A");
    let rev_before = mirror_a.revision();

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj_b.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("thread-b".to_string()),
            title: None,
            program: Some(mock_bin_str.clone()),
            args: None,
        })
        .await
        .expect("start thread B");
    let mut ws_b = client
        .connect_ws(Some(Path::new(&proj_b.project_dir)))
        .await
        .expect("connect WS for proj B");
    let _ = ws_b.next_message().await;

    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_b.project_dir.clone(),
            thread_id: "thread-b".to_string(),
            prompt: "Work on project B".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("prompt proj B");

    // Wait for proj B turn to finish on ws_b.
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws_b.next_message())
            .await
            .expect("ws_b timeout")
            .expect("ws_b open")
            .expect("ws_b decode");
        if matches!(
            msg,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            }
        ) {
            break;
        }
    }

    // ws_a should have received NOTHING from proj B.
    let unexpected = tokio::time::timeout(Duration::from_millis(120), ws_a.next_message()).await;
    assert!(
        unexpected.is_err(),
        "project-A WS must not receive project-B AgentEvents, got: {unexpected:?}"
    );

    // Failed turn (`[malformed]`) on Proj A streams TurnFailed, persists Failed, and allows
    // subsequent turn to respawn cleanly and succeed.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a.project_dir.clone(),
            thread_id: "dup-thread".to_string(),
            prompt: "[malformed]".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("send malformed turn");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws_a.next_message())
            .await
            .expect("ws_a failed timeout")
            .expect("ws_a open")
            .expect("ws_a decode");
        assert_eq!(
            mirror_a
                .apply_ws_message(&client, &msg)
                .await
                .expect("mirror ignores AgentEvent"),
            None
        );
        if matches!(
            msg,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnFailed { .. },
                ..
            }
        ) {
            break;
        }
    }
    assert_eq!(mirror_a.revision(), rev_before);

    // Follow-up turn on the same thread recovers cleanly by respawning the ACP subprocess.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a.project_dir.clone(),
            thread_id: "dup-thread".to_string(),
            prompt: "Recovered turn".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("send recovery turn");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws_a.next_message())
            .await
            .expect("ws_a recovery timeout")
            .expect("ws_a open")
            .expect("ws_a decode");
        if matches!(
            msg,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnCompleted {
                    stop_reason: StopReason::EndTurn
                },
                ..
            }
        ) {
            break;
        }
    }

    let persisted = client
        .get_chat_thread(Path::new(&proj_a.project_dir), "dup-thread")
        .await
        .expect("load persisted thread");
    assert_eq!(persisted.thread.turns.len(), 2);
    assert_eq!(persisted.thread.turns[0].status, TurnStatus::Failed);
    assert!(persisted.thread.turns[0].error.is_some());
    assert_eq!(persisted.thread.turns[1].status, TurnStatus::Completed);
    assert!(persisted.thread.turns[1].assistant_text.contains("Recovered turn"));

    // Overlapping prompt on an in-flight slow turn returns 409 Conflict without disturbing the
    // running turn or its cancellation.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a.project_dir.clone(),
            thread_id: "dup-thread".to_string(),
            prompt: "[slow] Active turn".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("start slow turn");

    let _ = tokio::time::timeout(Duration::from_secs(3), ws_a.next_message())
        .await
        .expect("slow turn started event");

    let conflict_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj_a.project_dir.clone(),
            thread_id: "dup-thread".to_string(),
            prompt: "Overlapping prompt".to_string(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect_err("overlapping prompt must return 409 Conflict");
    assert!(matches!(
        conflict_err,
        DaemonError::HttpStatus { status: 409, .. }
    ));

    let cancel = client
        .cancel_chat_turn(Path::new(&proj_a.project_dir), "dup-thread")
        .await
        .expect("cancel active slow turn");
    assert!(cancel.cancelled);

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws_a.next_message())
            .await
            .expect("cancel finish timeout")
            .expect("ws_a open")
            .expect("ws_a decode");
        if matches!(
            msg,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnCompleted {
                    stop_reason: StopReason::Cancelled
                },
                ..
            }
        ) {
            break;
        }
    }

    ws_a.close().await.expect("close ws_a");
    ws_b.close().await.expect("close ws_b");
    daemon.shutdown().await.expect("shutdown daemon");
}
