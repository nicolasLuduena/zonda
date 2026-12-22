use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    ACP_PROTOCOL_VERSION, AcpError, AcpLimits, AcpSession, AgentEvent, AgentProfile,
    AgentProfileKind, CHAT_SCHEMA_VERSION, CHATS_DIR_NAME, ChatParseLimits, ChatStore, ChatThread,
    ChatTurn, StopReason, ToolCallRecord, ToolCallStatus, TurnStatus, validate_thread_id,
};

fn mock_acp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-acp"))
}

fn mock_profile_with_limits(limits: AcpLimits) -> AgentProfile {
    AgentProfile {
        kind: AgentProfileKind::Mock,
        program: mock_acp_bin(),
        args: Vec::new(),
        env: BTreeMap::new(),
        limits,
    }
}

#[test]
fn agent_profiles_support_all_configured_kinds_and_validate_argv_safety() {
    let expected = [
        (AgentProfileKind::ClaudeCode, "claude-code"),
        (AgentProfileKind::GeminiCli, "gemini-cli"),
        (AgentProfileKind::Codex, "codex"),
        (AgentProfileKind::Mock, "mock"),
    ];

    for (kind, wire_name) in expected {
        assert_eq!(kind.as_str(), wire_name);
        assert_eq!(kind.to_string(), wire_name);
        assert_eq!(
            wire_name.parse::<AgentProfileKind>().expect("parse profile kind"),
            kind
        );

        let serialized = serde_json::to_string(&kind).expect("serialize profile kind");
        assert_eq!(serialized, format!("\"{wire_name}\""));
        let roundtrip: AgentProfileKind =
            serde_json::from_str(&serialized).expect("deserialize profile kind");
        assert_eq!(roundtrip, kind);

        let profile = if kind == AgentProfileKind::Mock {
            AgentProfile::custom(kind, mock_acp_bin(), Vec::new())
        } else {
            AgentProfile::for_kind(kind).expect("default profile for kind")
        };
        assert_eq!(profile.kind, kind);
        assert!(
            profile.validate().is_ok(),
            "built-in profile `{wire_name}` must pass validation"
        );
    }

    // Reject empty program.
    let empty_prog = AgentProfile::custom(AgentProfileKind::Mock, PathBuf::new(), Vec::new());
    assert!(matches!(
        empty_prog.validate(),
        Err(AcpError::InvalidProfile { field: "program", .. })
    ));

    // Reject .. traversal in program path.
    let traversal_prog = AgentProfile::custom(
        AgentProfileKind::Mock,
        PathBuf::from("/usr/bin/../bin/claude"),
        Vec::new(),
    );
    assert!(matches!(
        traversal_prog.validate(),
        Err(AcpError::PathTraversal { .. })
    ));

    // Reject NUL byte in argv.
    let nul_arg = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--flag\0evil".to_string()],
    );
    assert!(matches!(
        nul_arg.validate(),
        Err(AcpError::InvalidProfile { field: "args", .. })
    ));

    // Reject invalid env keys/values.
    let mut bad_env_profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    bad_env_profile
        .env
        .insert("BAD=KEY".to_string(), "val".to_string());
    assert!(matches!(
        bad_env_profile.validate(),
        Err(AcpError::InvalidProfile { field: "env", .. })
    ));
}

#[tokio::test]
async fn acp_session_multi_turn_stream_cancel_and_no_shell_interpolation() {
    let tmp = TempDir::new().expect("tempdir");
    let marker_file = tmp.path().join("shell_should_not_run.txt");

    // Pass shell metacharacters directly as an OS argv element; no shell may interpret them.
    let injected_arg = format!("; touch {}", marker_file.display());
    let profile = AgentProfile::custom(
        AgentProfileKind::Mock,
        mock_acp_bin(),
        vec!["--label".to_string(), injected_arg],
    );

    let session = AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn mock ACP session");

    assert_eq!(session.profile_kind(), AgentProfileKind::Mock);
    assert_eq!(session.initialize_result().protocol_version, ACP_PROTOCOL_VERSION);
    assert!(!session.session_id().is_empty());
    assert!(
        !marker_file.exists(),
        "shell metacharacters in argv must never be interpreted by a shell"
    );

    // Turn 1: stream structured tool call + update + ordered assistant chunks.
    let turn1 = session
        .start_prompt("Create launch banner")
        .await
        .expect("start turn 1");
    let (events1, stop1) = turn1.collect_events().await.expect("collect turn 1");
    assert_eq!(stop1, StopReason::EndTurn);

    let mut saw_tool_call = false;
    let mut saw_tool_update = false;
    let mut text1 = String::new();
    for event in &events1 {
        match event {
            AgentEvent::ToolCall(step) => {
                saw_tool_call = true;
                assert!(!step.tool_call_id.is_empty());
                assert!(!step.title.is_empty());
                assert_eq!(step.status, ToolCallStatus::InProgress);
            }
            AgentEvent::ToolCallUpdate(update) => {
                saw_tool_update = true;
                assert_eq!(update.status, Some(ToolCallStatus::Completed));
            }
            AgentEvent::MessageChunk { text } => {
                text1.push_str(text);
            }
            AgentEvent::ThoughtChunk { .. }
            | AgentEvent::ConfigOptionsUpdated { .. }
            | AgentEvent::CurrentModeUpdated { .. }
            | AgentEvent::TurnCompleted { .. }
            | AgentEvent::TurnFailed { .. } => {}
        }
    }
    assert!(saw_tool_call, "expected at least one ToolCall event in turn 1");
    assert!(
        saw_tool_update,
        "expected at least one ToolCallUpdate event in turn 1"
    );
    assert!(
        text1.contains("Create launch banner"),
        "expected assistant text to echo prompt, got: {text1:?}"
    );
    assert!(
        matches!(
            events1.last(),
            Some(AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn
            })
        ),
        "final event must be TurnCompleted(EndTurn), got: {:?}",
        events1.last()
    );

    // Turn 2 on the same live session.
    let turn2 = session
        .start_prompt("Adjust headline spacing")
        .await
        .expect("start turn 2");
    let (events2, stop2) = turn2.collect_events().await.expect("collect turn 2");
    assert_eq!(stop2, StopReason::EndTurn);
    let text2: String = events2
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        text2.contains("Adjust headline spacing"),
        "expected turn 2 assistant text, got: {text2:?}"
    );

    // Turn 3: cancel an in-flight slow turn cleanly.
    let mut slow_turn = session
        .start_prompt("[slow] Render full preview")
        .await
        .expect("start slow turn");

    // Wait for first streamed event to prove the turn is genuinely in-flight.
    let first_event = tokio::time::timeout(Duration::from_secs(3), slow_turn.next_event())
        .await
        .expect("timed out waiting for initial slow-turn event")
        .expect("stream must yield an initial event")
        .expect("initial event must succeed");
    assert!(
        matches!(
            first_event,
            AgentEvent::ToolCall(_) | AgentEvent::MessageChunk { .. }
        ),
        "expected initial in-flight event, got: {first_event:?}"
    );

    session.cancel().await.expect("send session/cancel");

    let mut final_stop = None;
    while let Some(item) = tokio::time::timeout(Duration::from_secs(3), slow_turn.next_event())
        .await
        .expect("timed out waiting for cancelled turn to finish")
    {
        let ev = item.expect("cancelled turn event must decode");
        if let AgentEvent::TurnCompleted { stop_reason } = ev {
            final_stop = Some(stop_reason);
        }
    }
    assert_eq!(
        final_stop,
        Some(StopReason::Cancelled),
        "cancelling an in-flight turn must complete with StopReason::Cancelled"
    );

    session.close().await.expect("close ACP session cleanly");
}

#[tokio::test]
async fn adversarial_acp_transport_enforces_message_size_depth_and_json_bounds() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Oversized frame from agent is rejected before full allocation/decoding.
    let small_limits = AcpLimits {
        max_message_bytes: 2048,
        max_json_depth: 16,
        shutdown_grace_ms: 1000,
        ..AcpLimits::default()
    };
    let session = AcpSession::spawn(&mock_profile_with_limits(small_limits), tmp.path(), Vec::new())
        .await
        .expect("spawn bounded mock session");
    let turn = session
        .start_prompt("[oversize]")
        .await
        .expect("start oversize turn");
    let err = turn
        .collect_events()
        .await
        .expect_err("oversized agent frame must fail cleanly");
    assert!(
        matches!(err, AcpError::MessageTooLarge { .. }),
        "expected MessageTooLarge, got: {err:?}"
    );
    let _ = session.close().await;

    // 2. Deeply nested JSON frame from agent is rejected pre-decode.
    let session_deep = AcpSession::spawn(&mock_profile_with_limits(small_limits), tmp.path(), Vec::new())
        .await
        .expect("spawn deep-json mock session");
    let turn_deep = session_deep
        .start_prompt("[deep-json]")
        .await
        .expect("start deep-json turn");
    let err_deep = turn_deep
        .collect_events()
        .await
        .expect_err("deeply nested agent frame must fail cleanly");
    assert!(
        matches!(err_deep, AcpError::NestingTooDeep { .. }),
        "expected NestingTooDeep, got: {err_deep:?}"
    );
    let _ = session_deep.close().await;

    // 3. Malformed JSON frame from agent returns structured MalformedJson error.
    let session_bad = AcpSession::spawn(&mock_profile_with_limits(AcpLimits::default()), tmp.path(), Vec::new())
        .await
        .expect("spawn malformed-json mock session");
    let turn_bad = session_bad
        .start_prompt("[malformed]")
        .await
        .expect("start malformed turn");
    let err_bad = turn_bad
        .collect_events()
        .await
        .expect_err("malformed agent frame must fail cleanly");
    assert!(
        matches!(err_bad, AcpError::MalformedJson { .. }),
        "expected MalformedJson, got: {err_bad:?}"
    );
    let _ = session_bad.close().await;
}

#[test]
fn chat_store_persists_atomically_and_rejects_traversal_symlinks_and_oversize() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("studio-project");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let store = ChatStore::new(&project_dir).expect("create ChatStore");
    let mut thread = ChatThread::new(
        "thread-alpha_01".to_string(),
        project_dir.to_string_lossy().into_owned(),
        AgentProfileKind::Mock,
        Some("Launch Copy".to_string()),
        "2026-12-15T10:00:00Z".to_string(),
    )
    .expect("construct thread");

    thread.turns.push(ChatTurn {
        turn_id: "turn-1".to_string(),
        turn_index: 1,
        prompt: "Draft hero headline".to_string(),
        assistant_text: "Hero headline ready.".to_string(),
        thought_text: None,
        steps: vec![ToolCallRecord {
            tool_call_id: "tc-1".to_string(),
            title: "Inspect project".to_string(),
            kind: Some("read".to_string()),
            status: ToolCallStatus::Completed,
            raw_input: Some(serde_json::json!({ "scope": "deliverables" })),
            raw_output: Some(serde_json::json!({ "count": 1 })),
            text_offset: None,
        }],
        attachments: Vec::new(),
        status: TurnStatus::Completed,
        stop_reason: Some(StopReason::EndTurn),
        error: None,
        started_at: "2026-12-15T10:00:01Z".to_string(),
        completed_at: Some("2026-12-15T10:00:02Z".to_string()),
        snapshot_link: None,
        diff_summary: None,
    });

    let saved_path = store.save_thread(&thread).expect("save chat thread");
    assert_eq!(
        saved_path,
        fs::canonicalize(&project_dir)
            .expect("canonical project")
            .join(".zonda")
            .join(CHATS_DIR_NAME)
            .join("thread-alpha_01.json")
    );
    let raw_saved = fs::read_to_string(&saved_path).expect("read persisted thread json");
    assert!(
        raw_saved.ends_with('\n'),
        "persisted chat JSON must end with a trailing newline"
    );

    let reloaded = store
        .load_thread("thread-alpha_01")
        .expect("reload persisted chat thread");
    assert_eq!(reloaded.schema_version, CHAT_SCHEMA_VERSION);
    assert_eq!(reloaded, thread);

    let listed = store.list_threads().expect("list persisted threads");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "thread-alpha_01");
    assert_eq!(listed[0].turn_count, 1);

    // Adversarial thread IDs must be rejected before touching the filesystem.
    for bad_id in [
        "",
        ".",
        "..",
        "../escape",
        "..\\escape",
        "nested/thread",
        "nested\\thread",
        ".hidden",
        "-leading-dash",
        "bad id with spaces",
        "bad\0nul",
        &"a".repeat(65),
    ] {
        assert!(
            matches!(validate_thread_id(bad_id), Err(AcpError::InvalidThreadId { .. })),
            "thread ID `{bad_id:?}` must be rejected"
        );
        assert!(
            matches!(store.load_thread(bad_id), Err(AcpError::InvalidThreadId { .. })),
            "load_thread(`{bad_id:?}`) must return InvalidThreadId"
        );
        assert!(
            matches!(store.thread_path(bad_id), Err(AcpError::InvalidThreadId { .. })),
            "thread_path(`{bad_id:?}`) must return InvalidThreadId"
        );
    }

    // Oversized chat JSON file rejected pre-decode.
    let tight_store = ChatStore::with_limits(
        &project_dir,
        ChatParseLimits {
            max_bytes: 128,
            max_depth: 16,
            max_turns: 8,
        },
    )
    .expect("tight store");
    assert!(matches!(
        tight_store.load_thread("thread-alpha_01"),
        Err(AcpError::FileTooLarge { .. })
    ));

    // Deeply nested chat JSON file rejected pre-decode.
    let deep_path = store.chats_dir().join("deep-thread.json");
    let mut deep_json = String::new();
    for _ in 0..80 {
        deep_json.push('[');
    }
    for _ in 0..80 {
        deep_json.push(']');
    }
    fs::write(&deep_path, deep_json).expect("write deep json");
    assert!(matches!(
        store.load_thread("deep-thread"),
        Err(AcpError::NestingTooDeep { .. })
    ));

    // Symlink escape inside .zonda/chats/ rejected on load and save.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside-secret.json");
        fs::write(&outside, &raw_saved).expect("write outside file");
        let symlink_path = store.chats_dir().join("escaped-thread.json");
        symlink(&outside, &symlink_path).expect("create symlink escape");

        assert!(
            matches!(
                store.load_thread("escaped-thread"),
                Err(AcpError::PathTraversal { .. })
            ),
            "symlink escaping .zonda/chats/ must be rejected on load"
        );

        let mut escaped_thread = thread.clone();
        escaped_thread.id = "escaped-thread".to_string();
        assert!(
            matches!(
                store.save_thread(&escaped_thread),
                Err(AcpError::PathTraversal { .. })
            ),
            "symlink escaping .zonda/chats/ must be rejected on save"
        );
    }

    // Reject ChatStore::new on traversal project path.
    let traversal_proj = Path::new("/tmp/zonda/../escape");
    assert!(matches!(
        ChatStore::new(traversal_proj),
        Err(AcpError::PathTraversal { .. })
    ));
}
