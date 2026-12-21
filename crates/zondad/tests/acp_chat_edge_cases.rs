use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, ChatStore, ChatTurn, DEFAULT_MAX_TURNS_PER_THREAD, StopReason,
    TurnStatus, find_mock_acp_binary,
};
use zondad::{
    ChatAttachmentInput, ChatPromptRequest, ChatSetConfigRequest, ChatStartRequest, DaemonClient,
    DaemonConfig, DaemonError, DocumentMirror, WsServerMessage, start_daemon,
};

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status_line = response.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, response)
}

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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            snapshot_link: None,
            diff_summary: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            workspace_context: None,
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
            snapshot_link: None,
            diff_summary: None,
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
            workspace_context: None,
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

#[tokio::test]
async fn failed_set_config_during_active_turn_preserves_runtime_and_persisted_profile() {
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
        .new_project("Profile Guard", Some(&tmp.path().join("proj")), None, None)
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
            thread_id: Some("profile-guard".to_string()),
            title: None,
            program: Some(mock_bin_str.clone()),
            args: Some(vec!["--config-mode".to_string(), "full".to_string()]),
        })
        .await
        .expect("start profile-guard thread");

    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "profile-guard".to_string(),
            prompt: "[slow] active turn".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("start slow turn");
    let _ = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("slow turn event timeout")
        .expect("ws open")
        .expect("ws decode");

    // A profile-changing set_config that would respawn the session must return 409 while the
    // active turn runs, without mutating runtime.profile (poisoned program would break respawn).
    let conflict = client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "profile-guard".to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: None,
            profile: Some(AgentProfileKind::Mock),
            program: Some("/nonexistent/poisoned-profile-acp".to_string()),
            args: None,
        })
        .await
        .expect_err("active turn must reject profile respawn with 409");
    assert!(
        matches!(conflict, DaemonError::HttpStatus { status: 409, .. }),
        "expected 409 TurnInProgress, got: {conflict:?}"
    );

    let persisted = client
        .get_chat_thread(&proj_path, "profile-guard")
        .await
        .expect("reload thread");
    assert_eq!(persisted.thread.profile, AgentProfileKind::Mock);

    let cancel = client
        .cancel_chat_turn(&proj_path, "profile-guard")
        .await
        .expect("cancel slow turn");
    assert!(cancel.cancelled);
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("cancel ws timeout")
            .expect("ws open")
            .expect("ws decode");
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

    // Force the cached ACP child to exit while idle, then verify the next prompt respawns with
    // the original unpoisoned runtime profile and succeeds.
    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "profile-guard".to_string(),
            prompt: "[exit-after-turn]".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send exit-after-turn");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("exit-after-turn ws timeout")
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
    tokio::time::sleep(Duration::from_millis(120)).await;

    client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "profile-guard".to_string(),
            prompt: "respawn after profile guard".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("respawn must use original unpoisoned runtime profile");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("respawn ws timeout")
            .expect("ws open")
            .expect("ws decode");
        match msg {
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnCompleted {
                    stop_reason: StopReason::EndTurn,
                },
                ..
            } => break,
            WsServerMessage::AgentEvent {
                event: AgentEvent::TurnFailed { error },
                ..
            } => panic!("respawn used poisoned runtime profile: {error}"),
            _ => {}
        }
    }

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn attachment_preflight_rejects_aggregate_over_16mib_with_413_and_leaf_symlink_with_400() {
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
        .new_project("Preflight Guard", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&proj.project_dir);

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("preflight-thread".to_string()),
            title: None,
            program: Some(mock_bin_str),
            args: Some(vec!["--config-mode".to_string(), "full".to_string()]),
        })
        .await
        .expect("start preflight thread");

    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("create scratch");
    // Sparse 4 MiB PNGs: metadata size triggers base64 expansion preflight without allocating
    // 12 × 4 MiB of file contents or ~64 MiB of transient base64 strings.
    let mut oversized_attachments = Vec::new();
    for index in 0..12u32 {
        let path = scratch.join(format!("sparse-{index}.png"));
        let file = fs::File::create(&path).expect("create sparse png");
        file.set_len(4 * 1024 * 1024).expect("set sparse length");
        oversized_attachments.push(ChatAttachmentInput::LocalFile {
            path: path.to_string_lossy().into_owned(),
        });
    }

    let oversized_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "preflight-thread".to_string(),
            prompt: "aggregate preflight".to_string(),
            attachments: oversized_attachments,
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("aggregate >16 MiB attachment payload must be rejected");
    assert!(
        matches!(
            oversized_err,
            DaemonError::HttpStatus { status: 413, .. }
        ),
        "expected HTTP 413 MessageTooLarge, got: {oversized_err:?}"
    );

    let rolled_back = client
        .get_chat_thread(&proj_path, "preflight-thread")
        .await
        .expect("reload preflight thread");
    assert!(
        rolled_back.thread.turns.is_empty(),
        "preflight rejection must roll back the saved Running turn"
    );

    #[cfg(unix)]
    {
        let real = scratch.join("real-notes.txt");
        fs::write(&real, "must not be reachable via leaf symlink").expect("write real file");
        let leaf_link = scratch.join("leaf-link.txt");
        std::os::unix::fs::symlink(&real, &leaf_link).expect("create leaf symlink");
        let symlink_err = client
            .send_chat_prompt(&ChatPromptRequest {
                project_dir: proj.project_dir.clone(),
                thread_id: "preflight-thread".to_string(),
                prompt: "symlink leaf".to_string(),
                attachments: vec![ChatAttachmentInput::LocalFile {
                    path: leaf_link.to_string_lossy().into_owned(),
                }],
                profile: None,
                program: None,
                args: None,
                workspace_context: None,
            })
            .await
            .expect_err("leaf symlink LocalFile must be rejected");
        assert!(
            matches!(symlink_err, DaemonError::HttpStatus { status: 400, .. }),
            "expected HTTP 400 for leaf symlink, got: {symlink_err:?}"
        );
    }

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn chat_config_and_prompt_routes_reject_traversal_bad_auth_origin_and_host() {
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
        .new_project("Route Security", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();
    let traversal_dir = format!("{}/sub/../escape", tmp.path().display());

    let cases = [
        (
            "/v1/chats/prompt",
            json!({
                "project_dir": proj.project_dir.clone(),
                "thread_id": "security-thread",
                "prompt": "hello"
            })
            .to_string(),
            json!({
                "project_dir": traversal_dir.clone(),
                "thread_id": "security-thread",
                "prompt": "hello"
            })
            .to_string(),
        ),
        (
            "/v1/chats/config",
            json!({
                "project_dir": proj.project_dir.clone(),
                "thread_id": "security-thread"
            })
            .to_string(),
            json!({
                "project_dir": traversal_dir.clone(),
                "thread_id": "security-thread"
            })
            .to_string(),
        ),
    ];

    for (endpoint, valid_body, traversal_body) in &cases {
        // Traversal project_dir -> 400 with valid auth and host.
        let (traversal_status, traversal_resp) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{traversal_body}",
                traversal_body.len()
            ),
        );
        assert_eq!(
            traversal_status, 400,
            "{endpoint} traversal project_dir must return 400, got: {traversal_status}\n{traversal_resp}"
        );

        let post = |headers: &str| {
            format!(
                "POST {endpoint} HTTP/1.1\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{valid_body}",
                valid_body.len()
            )
        };

        let (missing_auth, _) = send_raw_http(
            port,
            &post(&format!("Host: 127.0.0.1:{port}\r\n")),
        );
        assert_eq!(
            missing_auth, 401,
            "{endpoint} without bearer token must return 401"
        );

        let (bad_auth, _) = send_raw_http(
            port,
            &post(&format!(
                "Host: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\n"
            )),
        );
        assert_eq!(
            bad_auth, 401,
            "{endpoint} with bad bearer token must return 401"
        );

        let (foreign_origin, _) = send_raw_http(
            port,
            &post(&format!(
                "Host: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\n"
            )),
        );
        assert_eq!(
            foreign_origin, 403,
            "{endpoint} with foreign Origin must return 403"
        );

        let (bad_host, _) = send_raw_http(
            port,
            &post(&format!(
                "Host: evil.example:{port}\r\nAuthorization: Bearer {token}\r\n"
            )),
        );
        assert!(
            matches!(bad_host, 400 | 403),
            "{endpoint} with bad Host must return 400/403, got: {bad_host}"
        );
    }

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn failed_profile_switch_in_set_config_and_send_prompt_tears_down_respawned_session() {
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
        .new_project("Rollback Guard", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&proj.project_dir);

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: proj.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("rollback-guard".to_string()),
            title: None,
            program: Some(mock_bin_str.clone()),
            args: Some(vec!["--config-mode".to_string(), "none".to_string()]),
        })
        .await
        .expect("start rollback-guard thread");

    let initial_cfg = client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-guard".to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("inspect initial none config");
    assert!(
        initial_cfg.session_config.model_option().is_none(),
        "initial session must expose no model option in --config-mode none"
    );

    // 1. Profile-switching set_config spawns `--config-mode full`, then fails on invalid model.
    let err = client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-guard".to_string(),
            config_id: Some("model".to_string()),
            value: Some("invalid-model".to_string()),
            fallback_permission_policy: None,
            profile: Some(AgentProfileKind::Mock),
            program: Some(mock_bin_str.clone()),
            args: Some(vec!["--config-mode".to_string(), "full".to_string()]),
        })
        .await
        .expect_err("invalid model on switched profile must fail");
    assert!(
        matches!(err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 InvalidConfigOption, got: {err:?}"
    );

    let after_failed_cfg = client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-guard".to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("inspect config after failed set_config rollback");
    assert!(
        after_failed_cfg.session_config.model_option().is_none(),
        "failed set_config must tear down the spawned --config-mode full session instead of leaking it"
    );

    // 2. Profile-switching send_prompt spawns `--config-mode full` (which advertises image
    //    capability), then fails with 413 in `build_prompt_blocks` due to aggregate >16 MiB
    //    attachments.
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("create scratch");
    let mut oversized_attachments = Vec::new();
    for index in 0..12u32 {
        let path = scratch.join(format!("rollback-sparse-{index}.png"));
        let file = fs::File::create(&path).expect("create sparse png");
        file.set_len(4 * 1024 * 1024).expect("set sparse length");
        oversized_attachments.push(ChatAttachmentInput::LocalFile {
            path: path.to_string_lossy().into_owned(),
        });
    }

    let prompt_err = client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-guard".to_string(),
            prompt: "switch and fail".to_string(),
            attachments: oversized_attachments,
            profile: Some(AgentProfileKind::Mock),
            program: Some(mock_bin_str),
            args: Some(vec!["--config-mode".to_string(), "full".to_string()]),
            workspace_context: None,
        })
        .await
        .expect_err("oversized attachments on switched profile must fail with 413");
    assert!(
        matches!(prompt_err, DaemonError::HttpStatus { status: 413, .. }),
        "expected HTTP 413 MessageTooLarge, got: {prompt_err:?}"
    );

    let rolled_back_thread = client
        .get_chat_thread(&proj_path, "rollback-guard")
        .await
        .expect("reload rollback-guard thread");
    assert!(
        rolled_back_thread.thread.turns.is_empty(),
        "failed send_prompt must roll back the Running turn"
    );

    let after_failed_prompt = client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: proj.project_dir.clone(),
            thread_id: "rollback-guard".to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("inspect config after failed send_prompt rollback");
    assert!(
        after_failed_prompt.session_config.model_option().is_none(),
        "failed send_prompt must tear down the spawned --config-mode full session instead of leaking it"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
