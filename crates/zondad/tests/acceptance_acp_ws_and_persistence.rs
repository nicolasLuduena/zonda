use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, CHATS_DIR_NAME, StopReason, ToolCallStatus, TurnStatus,
    find_mock_acp_binary,
};
use zondad::{
    ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig, WsEventStream,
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
            .expect("build zonda-mock-acp binary for integration test");
        assert!(status.success(), "building zonda-mock-acp must succeed");
        find_mock_acp_binary().expect("locate freshly built zonda-mock-acp binary")
    })
    .clone()
}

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

async fn collect_ws_turn_events(
    ws: &mut WsEventStream,
    expected_project: &str,
    expected_thread: &str,
    expected_turn: &str,
) -> Vec<(u64, AgentEvent)> {
    let mut collected = Vec::new();
    let mut last_seq = 0u64;

    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_message())
            .await
            .expect("timed out waiting for WS AgentEvent")
            .expect("WS stream closed before TurnCompleted")
            .expect("WS frame must decode cleanly");

        if let WsServerMessage::AgentEvent {
            project_dir,
            thread_id,
            turn_id,
            sequence,
            event,
        } = msg
        {
            assert_eq!(project_dir, expected_project);
            assert_eq!(thread_id, expected_thread);
            assert_eq!(turn_id, expected_turn);
            assert!(
                sequence > last_seq,
                "WS AgentEvent sequence must be strictly increasing ({sequence} <= {last_seq})"
            );
            last_seq = sequence;

            let done = matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnFailed { .. }
            );
            collected.push((sequence, event));
            if done {
                return collected;
            }
        }
    }
}

#[tokio::test]
async fn multi_turn_mock_acp_streams_over_ws_cancels_in_flight_and_reloads_across_restart() {
    let mock_bin = ensure_mock_acp_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("campaign-workspace");

    // --- Boot 1 ---
    let daemon1 = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad #1");

    let client1 = DaemonClient::from_discovery(daemon1.discovery().clone());
    let created = client1
        .new_project("AI Launch Campaign", Some(&project_dir), None, None)
        .await
        .expect("create project via zondad");
    let canonical_project = created.project_dir.clone();
    let canonical_project_path = PathBuf::from(&canonical_project);

    // Subscribe to project-scoped authenticated WebSocket stream.
    let mut ws1 = client1
        .connect_ws(Some(&canonical_project_path))
        .await
        .expect("connect WS #1");
    let hello = ws1
        .next_message()
        .await
        .expect("WS Hello")
        .expect("decode Hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    // Start chat thread with deterministic mock ACP profile.
    let started = client1
        .start_chat_thread(&ChatStartRequest {
            project_dir: canonical_project.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some("campaign-thread-1".to_string()),
            title: Some("Campaign Brainstorm".to_string()),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start chat thread");
    assert_eq!(started.project_dir, canonical_project);
    assert_eq!(started.thread.id, "campaign-thread-1");
    assert_eq!(started.thread.profile, AgentProfileKind::Mock);
    assert!(started.thread.turns.is_empty());

    // Turn 1
    let prompt1 = client1
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: canonical_project.clone(),
            thread_id: "campaign-thread-1".to_string(),
            prompt: "Build 1:1 launch graphic".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send turn 1 prompt");
    assert_eq!(prompt1.turn_index, 1);

    let events1 = collect_ws_turn_events(
        &mut ws1,
        &canonical_project,
        "campaign-thread-1",
        &prompt1.turn_id,
    )
    .await;
    assert!(
        events1
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::ToolCall(s) if s.status == ToolCallStatus::InProgress)),
        "turn 1 must stream ToolCall step event"
    );
    assert!(
        events1.iter().any(|(_, e)| matches!(
            e,
            AgentEvent::ToolCallUpdate(u) if u.status == Some(ToolCallStatus::Completed)
        )),
        "turn 1 must stream ToolCallUpdate completion event"
    );
    let turn1_text: String = events1
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        turn1_text.contains("Build 1:1 launch graphic"),
        "turn 1 streamed text mismatch: {turn1_text:?}"
    );
    assert!(matches!(
        events1.last(),
        Some((_, AgentEvent::TurnCompleted { stop_reason: StopReason::EndTurn }))
    ));

    // Turn 2 on same thread
    let prompt2 = client1
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: canonical_project.clone(),
            thread_id: "campaign-thread-1".to_string(),
            prompt: "Adapt to 9:16 vertical story".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send turn 2 prompt");
    assert_eq!(prompt2.turn_index, 2);

    let events2 = collect_ws_turn_events(
        &mut ws1,
        &canonical_project,
        "campaign-thread-1",
        &prompt2.turn_id,
    )
    .await;
    let turn2_text: String = events2
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        turn2_text.contains("Adapt to 9:16 vertical story"),
        "turn 2 streamed text mismatch: {turn2_text:?}"
    );
    assert!(matches!(
        events2.last(),
        Some((_, AgentEvent::TurnCompleted { stop_reason: StopReason::EndTurn }))
    ));

    // Turn 3: cancel in-flight slow turn via HTTP and verify Cancelled on WS + persistence.
    let prompt3 = client1
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: canonical_project.clone(),
            thread_id: "campaign-thread-1".to_string(),
            prompt: "[slow] Generate full campaign video".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send turn 3 slow prompt");
    assert_eq!(prompt3.turn_index, 3);

    // Wait for first in-flight WS event for turn 3 before cancelling.
    let first_t3 = tokio::time::timeout(Duration::from_secs(3), ws1.next_message())
        .await
        .expect("timed out waiting for turn 3 start event")
        .expect("WS open")
        .expect("decode WS frame");
    assert!(matches!(
        first_t3,
        WsServerMessage::AgentEvent { ref turn_id, .. } if turn_id == &prompt3.turn_id
    ));

    let cancel_resp = client1
        .cancel_chat_turn(&canonical_project_path, "campaign-thread-1")
        .await
        .expect("cancel in-flight turn 3");
    assert!(cancel_resp.cancelled);

    let remaining_t3 = collect_ws_turn_events(
        &mut ws1,
        &canonical_project,
        "campaign-thread-1",
        &prompt3.turn_id,
    )
    .await;
    assert!(
        matches!(
            remaining_t3.last(),
            Some((_, AgentEvent::TurnCompleted { stop_reason: StopReason::Cancelled }))
        ),
        "turn 3 must finish with StopReason::Cancelled, got: {:?}",
        remaining_t3.last()
    );

    // Verify persisted file exists at <project>/.zonda/chats/campaign-thread-1.json.
    let chat_file = canonical_project_path
        .join(".zonda")
        .join(CHATS_DIR_NAME)
        .join("campaign-thread-1.json");
    assert!(
        chat_file.is_file(),
        "expected persisted chat file at {}",
        chat_file.display()
    );

    ws1.close().await.expect("close WS #1");
    daemon1.shutdown().await.expect("shutdown zondad #1");

    // --- Boot 2 (restart zondad and verify accurate reload + continued conversation) ---
    let daemon2 = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad #2");
    let client2 = DaemonClient::from_discovery(daemon2.discovery().clone());

    let listed = client2
        .list_chat_threads(&canonical_project_path)
        .await
        .expect("list chat threads after restart");
    assert_eq!(listed.threads.len(), 1);
    assert_eq!(listed.threads[0].id, "campaign-thread-1");
    assert_eq!(listed.threads[0].turn_count, 3);

    let reloaded = client2
        .get_chat_thread(&canonical_project_path, "campaign-thread-1")
        .await
        .expect("get chat thread after restart");
    assert_eq!(reloaded.thread.turns.len(), 3);
    assert_eq!(reloaded.thread.turns[0].status, TurnStatus::Completed);
    assert!(reloaded.thread.turns[0].assistant_text.contains("Build 1:1 launch graphic"));
    assert!(!reloaded.thread.turns[0].steps.is_empty());
    assert_eq!(reloaded.thread.turns[1].status, TurnStatus::Completed);
    assert!(reloaded.thread.turns[1].assistant_text.contains("Adapt to 9:16 vertical story"));
    assert_eq!(reloaded.thread.turns[2].status, TurnStatus::Cancelled);
    assert_eq!(reloaded.thread.turns[2].stop_reason, Some(StopReason::Cancelled));

    // Continue the reloaded thread with Turn 4 on daemon #2.
    let mut ws2 = client2
        .connect_ws(Some(&canonical_project_path))
        .await
        .expect("connect WS #2");
    let _ = ws2.next_message().await;

    let prompt4 = client2
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: canonical_project.clone(),
            thread_id: "campaign-thread-1".to_string(),
            prompt: "Export final Spanish locale".to_string(),
            attachments: Vec::new(),
            profile: Some(AgentProfileKind::Mock),
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send turn 4 after restart");
    assert_eq!(prompt4.turn_index, 4);

    let events4 = collect_ws_turn_events(
        &mut ws2,
        &canonical_project,
        "campaign-thread-1",
        &prompt4.turn_id,
    )
    .await;
    assert!(matches!(
        events4.last(),
        Some((_, AgentEvent::TurnCompleted { stop_reason: StopReason::EndTurn }))
    ));

    let reloaded_after_t4 = client2
        .get_chat_thread(&canonical_project_path, "campaign-thread-1")
        .await
        .expect("get chat thread after turn 4");
    assert_eq!(reloaded_after_t4.thread.turns.len(), 4);
    assert!(
        reloaded_after_t4.thread.turns[3]
            .assistant_text
            .contains("Export final Spanish locale")
    );

    let close_resp = client2
        .close_chat_thread(&canonical_project_path, "campaign-thread-1")
        .await
        .expect("close chat thread cleanly");
    assert!(close_resp.closed);

    ws2.close().await.expect("close WS #2");
    daemon2.shutdown().await.expect("shutdown zondad #2");
}

#[tokio::test]
async fn adversarial_chat_endpoints_enforce_auth_host_origin_and_thread_id_traversal() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");
    let project_dir = tmp.path().join("sec-project");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let created = client
        .new_project("Sec Chat", Some(&project_dir), None, None)
        .await
        .expect("create project");
    let canonical_project = created.project_dir;

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    let list_body = format!(r#"{{"project_dir":"{canonical_project}"}}"#);
    let list_len = list_body.len();

    // Missing token -> 401
    let (status_no_auth, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/chats/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {list_len}\r\nConnection: close\r\n\r\n{list_body}"
        ),
    );
    assert_eq!(status_no_auth, 401);

    // Foreign Origin -> 403
    let (status_origin, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/chats/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {list_len}\r\nConnection: close\r\n\r\n{list_body}"
        ),
    );
    assert_eq!(status_origin, 403);

    // Spoofed Host -> 403/400
    let (status_host, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/chats/list HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {list_len}\r\nConnection: close\r\n\r\n{list_body}"
        ),
    );
    assert!(matches!(status_host, 400 | 403));

    // Path-traversal thread IDs rejected with HTTP 400 and structured JSON error body.
    for bad_tid in ["../escape", "sub/thread", "..", ".", "", ".hidden"] {
        let start_body = format!(
            r#"{{"project_dir":"{canonical_project}","profile":"mock","thread_id":"{bad_tid}"}}"#
        );
        let len = start_body.len();
        let (status, raw_resp) = send_raw_http(
            port,
            &format!(
                "POST /v1/chats/start HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{start_body}"
            ),
        );
        assert_eq!(
            status, 400,
            "traversal thread_id `{bad_tid}` on /v1/chats/start must return 400, got:\n{raw_resp}"
        );
        assert!(
            raw_resp.contains("\"error\""),
            "expected structured JSON ErrorResponse, got:\n{raw_resp}"
        );

        let get_body =
            format!(r#"{{"project_dir":"{canonical_project}","thread_id":"{bad_tid}"}}"#);
        let get_len = get_body.len();
        let (get_status, get_resp) = send_raw_http(
            port,
            &format!(
                "POST /v1/chats/get HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {get_len}\r\nConnection: close\r\n\r\n{get_body}"
            ),
        );
        assert_eq!(
            get_status, 400,
            "traversal thread_id `{bad_tid}` on /v1/chats/get must return 400, got:\n{get_resp}"
        );
    }

    // Traversal project_dir on /v1/chats/list rejected with HTTP 400.
    let bad_proj_body = format!(r#"{{"project_dir":"{}/sub/../escape"}}"#, tmp.path().display());
    let bad_proj_len = bad_proj_body.len();
    let (bad_proj_status, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/chats/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {bad_proj_len}\r\nConnection: close\r\n\r\n{bad_proj_body}"
        ),
    );
    assert_eq!(bad_proj_status, 400);

    // Ensure no escaped file was written next to .zonda/chats/.
    assert!(
        !PathBuf::from(&canonical_project)
            .join(".zonda")
            .join("escape.json")
            .exists()
    );
    let _ = fs::metadata(&canonical_project).expect("project dir intact");

    daemon.shutdown().await.expect("shutdown daemon");
}
