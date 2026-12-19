use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, ChatStore, ChatTurn, DEFAULT_MAX_TURNS_PER_THREAD, StopReason,
    TurnStatus, find_mock_acp_binary,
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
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

#[tokio::test]
async fn save_limits_reject_prompt_before_spawning_agent_and_failed_start_rolls_back_turn() {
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
    let proj = client
        .new_project("Bounds Guard", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&proj.project_dir);

    // 1. Seed a thread already at DEFAULT_MAX_TURNS_PER_THREAD so adding one more turn hits
    //    TooManyTurns BEFORE any subprocess is spawned or session/prompt is sent.
    let started = client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("full-thread".to_string()),
            title: None,
            program: Some("/nonexistent/must-never-spawn-agent".to_string()),
            args: None,
        })
        .await
        .expect("start full-thread");
    assert_eq!(started.thread.turns.len(), 0);

    let store = ChatStore::new(&proj_path).expect("open ChatStore");
    let mut full_thread = store.load_thread("full-thread").expect("load full-thread");
    for idx in 1..=(DEFAULT_MAX_TURNS_PER_THREAD as u64) {
        full_thread.turns.push(ChatTurn {
            turn_id: format!("turn-{idx}"),
            turn_index: idx,
            prompt: "p".to_string(),
            assistant_text: "a".to_string(),
            thought_text: None,
            steps: Vec::new(),
            attachments: Vec::new(),
            status: TurnStatus::Completed,
            stop_reason: Some(StopReason::EndTurn),
            error: None,
            started_at: "2026-12-15T10:00:00Z".to_string(),
            completed_at: Some("2026-12-15T10:00:01Z".to_string()),
        });
    }
    store.save_thread(&full_thread).expect("seed max_turns thread");

    // If spawn ran before save_thread, the nonexistent binary would return 404/500 I/O error.
    // Because save_thread runs first, TooManyTurns fires with 400 Bad Request and never spawns.
    let too_many_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "full-thread".to_string(),
            prompt: "one turn too many".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect_err("exceeding max_turns must fail before spawning agent");
    assert!(
        matches!(too_many_err, DaemonError::HttpStatus { status: 400, ref message } if message.contains("turn count")),
        "expected 400 TooManyTurns before spawn, got: {too_many_err:?}"
    );

    // 2. When save_thread succeeds but spawning the agent subprocess fails, the saved Running turn
    //    is rolled back cleanly so zero dangling Running turn remains on disk.
    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("rollback-thread".to_string()),
            title: None,
            program: Some("/nonexistent/missing-acp-binary".to_string()),
            args: None,
        })
        .await
        .expect("start rollback-thread");

    let spawn_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-thread".to_string(),
            prompt: "should roll back".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect_err("missing agent binary must fail");
    assert!(matches!(spawn_err, DaemonError::HttpStatus { .. }));

    let after_rollback = client
        .get_chat_thread(&proj_path, "rollback-thread")
        .await
        .expect("load rollback-thread");
    assert!(
        after_rollback.thread.turns.is_empty(),
        "failed start_prompt/spawn must roll back the pre-saved Running turn, found: {:?}",
        after_rollback.thread.turns
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn idle_exit_respawns_transparently_and_close_during_hang_persists_failed_turn() {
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
    let proj = client
        .new_project("Idle Respawn", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&proj.project_dir);

    let mut ws = client
        .connect_ws(Some(&proj_path))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("respawn-thread".to_string()),
            title: None,
            program: Some(mock_bin_str),
            args: None,
        })
        .await
        .expect("start respawn-thread");

    // Turn 1: mock completes normally and immediately exits while idle.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "respawn-thread".to_string(),
            prompt: "[exit-after-turn] Turn 1".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("send turn 1");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("turn 1 ws timeout")
            .expect("ws open")
            .expect("ws decode");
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

    // Allow the idle child exit + EOF to mark the cached AcpSession closed.
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Turn 2 must detect SessionClosed, transparently respawn a fresh ACP subprocess, and succeed.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "respawn-thread".to_string(),
            prompt: "Turn 2 after idle crash".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("turn 2 must respawn transparently after idle exit");

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("turn 2 ws timeout")
            .expect("ws open")
            .expect("ws decode");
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

    // Turn 3: unresponsive agent that ignores session/cancel; closing the thread must kill the
    // child, wake the turn stream, and persist TurnStatus::Failed (never stuck Running).
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "respawn-thread".to_string(),
            prompt: "[hang-ignore-cancel]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("start unresponsive turn 3");

    let initial = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("turn 3 initial event timeout")
        .expect("ws open")
        .expect("ws decode");
    assert!(matches!(
        initial,
        WsServerMessage::AgentEvent {
            event: AgentEvent::ToolCall(_),
            ..
        }
    ));

    let closed = client
        .close_chat_thread(&proj_path, "respawn-thread")
        .await
        .expect("close thread during unresponsive turn");
    assert!(closed.closed);

    let persisted = client
        .get_chat_thread(&proj_path, "respawn-thread")
        .await
        .expect("reload thread after close");
    assert_eq!(persisted.thread.turns.len(), 3);
    assert_eq!(persisted.thread.turns[0].status, TurnStatus::Completed);
    assert_eq!(persisted.thread.turns[1].status, TurnStatus::Completed);
    assert_eq!(
        persisted.thread.turns[2].status,
        TurnStatus::Failed,
        "turn killed during close_thread must persist as Failed, never stay Running"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn remaining_file_budget_counts_step_payloads_and_persists_truncated_failed_turn() {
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
    let proj = client
        .new_project("Budget Guard", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&proj.project_dir);

    let mut ws = client
        .connect_ws(Some(&proj_path))
        .await
        .expect("connect WS");
    let _ = ws.next_message().await;

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("budget-thread".to_string()),
            title: None,
            program: Some(mock_bin_str),
            args: None,
        })
        .await
        .expect("start budget-thread");

    // Seed ~3.8 MiB of existing thread history so remaining room under the 4 MiB file cap is
    // ~200 KiB — enough to start a new Running turn, but NOT enough to store `[huge-step]`'s
    // 512 KiB of raw_input/raw_output payloads.
    let store = ChatStore::new(&proj_path).expect("open ChatStore");
    let mut thread = store.load_thread("budget-thread").expect("load thread");
    let filler = "A".repeat(380 * 1024);
    for idx in 1..=10u64 {
        thread.turns.push(ChatTurn {
            turn_id: format!("turn-{idx}"),
            turn_index: idx,
            prompt: "history".to_string(),
            assistant_text: filler.clone(),
            thought_text: None,
            steps: Vec::new(),
            attachments: Vec::new(),
            status: TurnStatus::Completed,
            stop_reason: Some(StopReason::EndTurn),
            error: None,
            started_at: "2026-12-15T10:00:00Z".to_string(),
            completed_at: Some("2026-12-15T10:00:01Z".to_string()),
        });
    }
    store.save_thread(&thread).expect("seed ~3.8 MiB thread");

    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "budget-thread".to_string(),
            prompt: "[huge-step]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("start huge-step turn");

    // WS must report TurnFailed (never TurnCompleted when step payloads exceed remaining file room).
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("budget ws timeout")
            .expect("ws open")
            .expect("ws decode");
        match msg {
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnFailed { .. },
                ..
            } => break,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            } => panic!("must not broadcast TurnCompleted when remaining file budget is exceeded"),
            _ => {}
        }
    }

    let persisted = client
        .get_chat_thread(&proj_path, "budget-thread")
        .await
        .expect("reload budget-thread");
    assert_eq!(persisted.thread.turns.len(), 11);
    let last = persisted.thread.turns.last().expect("turn 11");
    assert_eq!(
        last.status,
        TurnStatus::Failed,
        "oversized step payload turn must persist as Failed, never stay Running"
    );
    assert!(last.error.is_some());

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}
