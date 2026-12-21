use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use zonda_acp::{
    AcpError, AcpLimits, AcpSession, AgentEvent, AgentProfile, AgentProfileKind,
    AttachmentSourceKind, ChatAttachmentRecord, ChatParseLimits, ChatStore, ChatThread, ChatTurn,
    McpServerConfig, McpTransport, PromptCapabilities, SessionConfigMechanism, SessionConfigState,
    StopReason, TurnStatus, encode_attachment_from_path, path_to_file_uri,
};

fn mock_acp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-acp"))
}

#[tokio::test]
async fn mcp_server_configs_serialize_cleanly_and_pass_through_session_new() {
    let tmp = TempDir::new().expect("tempdir");
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer test-token".to_string());
    let mcp_servers = vec![
        McpServerConfig {
            name: "zonda".to_string(),
            transport: McpTransport::Http {
                url: "http://127.0.0.1:4321/mcp".to_string(),
                headers,
            },
        },
        McpServerConfig {
            name: "helper".to_string(),
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: vec!["--stdio".to_string()],
                env: BTreeMap::new(),
            },
        },
    ];

    let profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    let session = AcpSession::spawn(&profile, tmp.path(), mcp_servers)
        .await
        .expect("spawn session with mcpServers");

    let turn = session
        .start_prompt("Ping with MCP")
        .await
        .expect("start prompt");
    let (_, stop) = turn.collect_events().await.expect("collect events");
    assert_eq!(stop, StopReason::EndTurn);
    session.close().await.expect("close session");
}

#[tokio::test]
async fn concurrent_start_prompt_returns_turn_in_progress_without_corrupting_active_turn() {
    let tmp = TempDir::new().expect("tempdir");
    let profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    let session = AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn session");

    let mut slow = session
        .start_prompt("[slow] busy work")
        .await
        .expect("start slow turn");

    // Confirm first event arrived so turn is actively running.
    let _ = tokio::time::timeout(Duration::from_secs(3), slow.next_event())
        .await
        .expect("first event timeout")
        .expect("event present")
        .expect("event ok");

    // Second concurrent prompt must be rejected with TurnInProgress.
    let err = session
        .start_prompt("overlapping prompt")
        .await
        .expect_err("overlapping prompt must fail");
    assert!(matches!(err, AcpError::TurnInProgress));

    session.cancel().await.expect("cancel slow turn");
    let (_, stop) = slow.collect_events().await.expect("drain cancelled turn");
    assert_eq!(stop, StopReason::Cancelled);
    session.close().await.expect("close session");
}

#[tokio::test]
async fn idle_agent_exit_marks_session_closed_for_start_prompt_and_cancel() {
    let tmp = TempDir::new().expect("tempdir");
    let profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    let session = AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn session");

    let turn = session
        .start_prompt("[exit-after-turn] finish then exit")
        .await
        .expect("start turn 1");
    let (_, stop) = turn.collect_events().await.expect("collect turn 1");
    assert_eq!(stop, StopReason::EndTurn);

    // Give the child a brief moment to exit and close stdout while idle.
    tokio::time::sleep(Duration::from_millis(80)).await;

    let prompt_err = session
        .start_prompt("turn after idle exit")
        .await
        .expect_err("start_prompt after idle exit must return SessionClosed");
    assert!(
        matches!(prompt_err, AcpError::SessionClosed),
        "expected AcpError::SessionClosed, got: {prompt_err:?}"
    );

    let cancel_err = session
        .cancel()
        .await
        .expect_err("cancel after idle exit must return SessionClosed");
    assert!(
        matches!(cancel_err, AcpError::SessionClosed),
        "expected AcpError::SessionClosed, got: {cancel_err:?}"
    );

    session.close().await.expect("close after idle exit must still reap cleanly");
}

#[tokio::test]
async fn shutdown_during_unresponsive_turn_fails_waiters_so_turn_handle_terminates() {
    let tmp = TempDir::new().expect("tempdir");
    let mut profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    profile.limits = AcpLimits {
        shutdown_grace_ms: 150,
        ..AcpLimits::default()
    };
    let session = std::sync::Arc::new(
        AcpSession::spawn(&profile, tmp.path(), Vec::new())
            .await
            .expect("spawn session"),
    );

    let mut turn = session
        .start_prompt("[hang-ignore-cancel]")
        .await
        .expect("start hanging turn");

    let first = tokio::time::timeout(Duration::from_secs(3), turn.next_event())
        .await
        .expect("initial event timeout")
        .expect("initial event present")
        .expect("initial event ok");
    assert!(matches!(first, AgentEvent::ToolCall(_)));

    // Keep an Arc<AcpSession> alive (matching drive_turn_stream) while shutdown kills the child
    // and aborts the reader task; turn.next_event() must still resolve with SessionClosed.
    let session_keepalive = std::sync::Arc::clone(&session);
    session.shutdown().await.expect("shutdown unresponsive session");

    let next = tokio::time::timeout(Duration::from_secs(2), turn.next_event())
        .await
        .expect("turn handle must not hang after shutdown");
    assert!(
        matches!(next, Some(Err(AcpError::SessionClosed)) | None),
        "expected SessionClosed or stream end after shutdown, got: {next:?}"
    );
    drop(session_keepalive);
}

#[test]
fn chat_store_enforces_schema_version_id_match_turn_cap_delete_and_dir_symlinks() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj");
    fs::create_dir_all(&project_dir).expect("create proj");

    let store = ChatStore::new(&project_dir).expect("store");
    let t1 = ChatThread::new(
        "t1".to_string(),
        project_dir.to_string_lossy().into_owned(),
        AgentProfileKind::Mock,
        None,
        "2026-12-15T10:00:00Z".to_string(),
    )
    .expect("t1");
    let t2 = ChatThread::new(
        "t2".to_string(),
        project_dir.to_string_lossy().into_owned(),
        AgentProfileKind::ClaudeCode,
        Some("Second".to_string()),
        "2026-12-15T11:00:00Z".to_string(),
    )
    .expect("t2");
    store.save_thread(&t1).expect("save t1");
    store.save_thread(&t2).expect("save t2");

    // Stray hidden temp file inside .zonda/chats/ must be ignored by list_threads.
    fs::write(store.chats_dir().join(".t1.deadbeef.tmp"), b"{broken").expect("write stray tmp");
    let listed = store.list_threads().expect("list threads");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, "t2", "newest updated_at must sort first");
    assert_eq!(listed[1].id, "t1");

    // Wrong schema_version rejected.
    let mut bad_ver = t1.clone();
    bad_ver.schema_version = 99;
    let bad_ver_json = serde_json::to_string_pretty(&bad_ver).expect("ser");
    fs::write(store.chats_dir().join("badver.json"), bad_ver_json).expect("write badver");
    assert!(matches!(
        store.load_thread("badver"),
        Err(AcpError::UnsupportedSchemaVersion { found: 99, .. })
    ));

    // Thread ID mismatch between filename and body rejected.
    let mismatch_json = serde_json::to_string_pretty(&t1).expect("ser");
    fs::write(store.chats_dir().join("othername.json"), mismatch_json).expect("write mismatch");
    assert!(matches!(
        store.load_thread("othername"),
        Err(AcpError::ThreadIdMismatch { .. })
    ));

    // TooManyTurns enforced on load and save.
    let capped_store = ChatStore::with_limits(
        &project_dir,
        ChatParseLimits {
            max_bytes: 1024 * 1024,
            max_depth: 64,
            max_turns: 1,
        },
    )
    .expect("capped store");
    let mut two_turns = t1.clone();
    two_turns.id = "two-turns".to_string();
    for idx in 1..=2u64 {
        two_turns.turns.push(ChatTurn {
            turn_id: format!("turn-{idx}"),
            turn_index: idx,
            prompt: "hi".to_string(),
            assistant_text: "ok".to_string(),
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
    assert!(matches!(
        capped_store.save_thread(&two_turns),
        Err(AcpError::TooManyTurns { actual: 2, max: 1 })
    ));
    store.save_thread(&two_turns).expect("save under default limits");
    assert!(matches!(
        capped_store.load_thread("two-turns"),
        Err(AcpError::TooManyTurns { actual: 2, max: 1 })
    ));

    // Delete works and is idempotent; traversal ID rejected.
    assert!(store.delete_thread("t1").expect("delete t1"));
    assert!(!store.delete_thread("t1").expect("delete t1 again"));
    assert!(matches!(
        store.delete_thread("../escape"),
        Err(AcpError::InvalidThreadId { .. })
    ));

    // Symlinked .zonda/chats directory escaping project root is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let proj_sym = tmp.path().join("proj-symlink-chats");
        let outside_dir = tmp.path().join("outside-chats");
        fs::create_dir_all(proj_sym.join(".zonda")).expect("create .zonda");
        fs::create_dir_all(&outside_dir).expect("create outside");
        symlink(&outside_dir, proj_sym.join(".zonda").join("chats")).expect("symlink chats");

        let sym_store = ChatStore::new(&proj_sym).expect("sym store");
        assert!(matches!(
            sym_store.list_threads(),
            Err(AcpError::PathTraversal { .. })
        ));
        assert!(matches!(
            sym_store.save_thread(&t1),
            Err(AcpError::PathTraversal { .. })
        ));
    }
}

#[tokio::test]
async fn mcp_http_headers_use_acp_array_schema_and_respect_agent_http_capability() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Wire JSON for McpTransport::Http must use ACP's `[{"name", "value"}]` array schema.
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer tok-123".to_string());
    let http_cfg = McpServerConfig {
        name: "zonda".to_string(),
        transport: McpTransport::Http {
            url: "http://127.0.0.1:43210/v1/mcp".to_string(),
            headers,
        },
    };
    let wire = serde_json::to_value(&http_cfg).expect("serialize McpServerConfig");
    assert_eq!(
        wire,
        serde_json::json!({
            "name": "zonda",
            "type": "http",
            "url": "http://127.0.0.1:43210/v1/mcp",
            "headers": [
                { "name": "Authorization", "value": "Bearer tok-123" }
            ]
        })
    );

    // Reject legacy map-shaped headers and duplicate header names on decode.
    let map_shaped = serde_json::json!({
        "name": "zonda",
        "type": "http",
        "url": "http://127.0.0.1:43210/v1/mcp",
        "headers": { "Authorization": "Bearer tok-123" }
    });
    assert!(serde_json::from_value::<McpServerConfig>(map_shaped).is_err());

    let dup_headers = serde_json::json!({
        "name": "zonda",
        "type": "http",
        "url": "http://127.0.0.1:43210/v1/mcp",
        "headers": [
            { "name": "Authorization", "value": "Bearer a" },
            { "name": "Authorization", "value": "Bearer b" }
        ]
    });
    assert!(serde_json::from_value::<McpServerConfig>(dup_headers).is_err());

    // 2. When agent does NOT advertise `agentCapabilities.mcpCapabilities.http: true`,
    //    `session/new` omits HTTP MCP servers while keeping Stdio MCP servers.
    let stdio_cfg = McpServerConfig {
        name: "helper".to_string(),
        transport: McpTransport::Stdio {
            command: "zonda-helper".to_string(),
            args: vec!["--stdio".to_string()],
            env: BTreeMap::new(),
        },
    };
    let no_http_profile = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--no-mcp-http".to_string()],
    );
    let session = AcpSession::spawn(
        &no_http_profile,
        tmp.path(),
        vec![http_cfg, stdio_cfg.clone()],
    )
    .await
    .expect("spawn mock ACP without HTTP MCP capability");
    assert!(!session.initialize_result().supports_mcp_http);

    let turn = session
        .start_prompt("[mcp-echo-servers]")
        .await
        .expect("start echo prompt");
    let (events, stop) = turn.collect_events().await.expect("collect echo turn");
    assert_eq!(stop, StopReason::EndTurn);

    let full_text: String = events
        .iter()
        .filter_map(|ev| match ev {
            AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let echoed: Vec<McpServerConfig> =
        serde_json::from_str(&full_text).expect("decode echoed mcpServers");
    assert_eq!(
        echoed,
        vec![stdio_cfg],
        "HTTP MCP server must be omitted when agent does not advertise mcpCapabilities.http"
    );

    session.close().await.expect("close session");
}

#[cfg(unix)]
#[test]
fn encode_attachment_rejects_leaf_symlink() {
    let tmp = TempDir::new().expect("tempdir");
    let real = tmp.path().join("real-secret.txt");
    fs::write(&real, "outside target content").expect("write real file");
    let link = tmp.path().join("leaf-link.txt");
    std::os::unix::fs::symlink(&real, &link).expect("create leaf symlink");

    let caps = PromptCapabilities {
        embedded_context: true,
        ..PromptCapabilities::default()
    };
    let err = encode_attachment_from_path(
        &link,
        AttachmentSourceKind::LocalFile,
        &caps,
        None,
        None,
    )
    .expect_err("leaf symlink attachment must be rejected");
    assert!(
        matches!(err, AcpError::AttachmentRejected { .. }),
        "expected AttachmentRejected, got: {err:?}"
    );
}

#[test]
fn chat_attachment_record_rejects_unknown_and_data_base64_fields() {
    let valid = json!({
        "name": "hero.png",
        "mime_type": "image/png",
        "size_bytes": 16,
        "source_kind": "local_file",
        "block_kind": "image"
    });
    let parsed: ChatAttachmentRecord =
        serde_json::from_value(valid.clone()).expect("valid record must decode");
    assert_eq!(parsed.name, "hero.png");

    let mut with_base64 = valid
        .as_object()
        .cloned()
        .expect("record JSON object");
    with_base64.insert("data_base64".to_string(), json!("iVBORw0KGgo="));
    assert!(
        serde_json::from_value::<ChatAttachmentRecord>(serde_json::Value::Object(with_base64))
            .is_err(),
        "stray data_base64 field must be rejected"
    );

    let mut with_unknown = valid.as_object().cloned().expect("record JSON object");
    with_unknown.insert("unexpected".to_string(), json!(true));
    assert!(
        serde_json::from_value::<ChatAttachmentRecord>(serde_json::Value::Object(with_unknown))
            .is_err(),
        "unknown field must be rejected"
    );
}

#[test]
fn windows_drive_paths_and_overlong_paths_are_bounded() {
    assert_eq!(
        path_to_file_uri(std::path::Path::new("C:\\foo\\bar.md")).expect("windows backslash uri"),
        "file:///C:/foo/bar.md"
    );
    assert_eq!(
        path_to_file_uri(std::path::Path::new("C:/foo/bar.md")).expect("windows slash uri"),
        "file:///C:/foo/bar.md"
    );
    let long = format!("/tmp/{}", "a".repeat(5000));
    assert!(matches!(
        path_to_file_uri(std::path::Path::new(&long)),
        Err(AcpError::AttachmentRejected { .. })
    ));
}

#[test]
fn non_array_config_options_is_rejected_even_with_legacy_maps() {
    let state = SessionConfigState::parse_from_session_new(&json!({
        "configOptions": { "not": "an array" },
        "models": {
            "currentModelId": "opus-4",
            "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
        },
        "modes": {
            "currentModeId": "plan",
            "availableModes": [{ "id": "plan", "name": "Plan" }]
        }
    }));
    assert!(
        state.options.is_empty(),
        "malformed non-array configOptions must be rejected, got: {:?}",
        state.options
    );
}

#[tokio::test]
async fn partial_legacy_config_update_preserves_sibling_mode_and_malformed_update_is_ignored() {
    let tmp = TempDir::new().expect("tempdir");
    let profile = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--config-mode".to_string(), "legacy".to_string()],
    );
    let session = AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn legacy session");

    let initial = session.session_config().await;
    assert_eq!(
        initial.model_option().map(|option| option.current_value.as_str()),
        Some("sonnet-4")
    );
    assert_eq!(
        initial.mode_option().map(|option| option.current_value.as_str()),
        Some("code")
    );

    // Models-only legacy config_option_update must merge the model without wiping sibling mode.
    let turn = session
        .start_prompt("[config-partial-legacy-models]")
        .await
        .expect("start partial legacy update turn");
    let (_, stop) = turn.collect_events().await.expect("collect partial update turn");
    assert_eq!(stop, StopReason::EndTurn);

    let after_partial = session.session_config().await;
    assert_eq!(
        after_partial
            .model_option()
            .map(|option| option.current_value.as_str()),
        Some("opus-4"),
        "partial legacy update must update the model option"
    );
    let mode = after_partial
        .mode_option()
        .expect("partial legacy update must preserve sibling mode option");
    assert_eq!(mode.current_value, "code");
    assert_eq!(mode.mechanism, SessionConfigMechanism::LegacyMode);

    // A malformed non-array configOptions payload (even with a legacy map) must be rejected
    // without wiping cached model or mode state.
    let turn = session
        .start_prompt("[config-malformed-update]")
        .await
        .expect("start malformed update turn");
    let (_, stop) = turn.collect_events().await.expect("collect malformed update turn");
    assert_eq!(stop, StopReason::EndTurn);

    let after_malformed = session.session_config().await;
    assert_eq!(
        after_malformed
            .model_option()
            .map(|option| option.current_value.as_str()),
        Some("opus-4"),
        "malformed update must not replace the model option"
    );
    assert_eq!(
        after_malformed
            .mode_option()
            .map(|option| option.current_value.as_str()),
        Some("code"),
        "malformed update must not wipe the mode option"
    );

    session.close().await.expect("close legacy session");
}
