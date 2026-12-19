//! Frozen acceptance tests for Issue #111 (`zondad`):
//! - `POST /v1/chats/agent-status` returning `session_config` + `prompt_capabilities` in
//!   `full`/`legacy`/`none` modes
//! - `POST /v1/chats/config` updating ACP options + `fallback_permission_policy`, persisting
//!   `ChatThread.preferences`, broadcasting `WsServerMessage::ChatSessionConfigUpdated`, and
//!   replaying saved preferences on session respawn (model -> effort -> mode)
//! - Cautious fallback `AutoApprove` (`none` mode): auto-approves normal `AllowOnce` requests,
//!   still prompts on refusal-first risky (`[permission-risky]`) and reject-only
//!   (`[permission-reject-only]`) requests, and stays inactive when ACP modes are advertised
//! - `POST /v1/chats/prompt` with `attachments: Vec<ChatAttachmentInput>` (`LocalFile`,
//!   `ProjectSmartMedia`, `ProjectCopyDoc`), attachments-only prompts, source immutability,
//!   no base64 persisted on disk, and adversarial path/symlink/count/missing-asset guards

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, AttachmentSourceKind, FallbackPermissionPolicy,
    MAX_ATTACHMENTS_PER_PROMPT, PermissionOptionKind, PermissionRequest, SessionConfigMechanism,
    StopReason, TurnStatus, find_mock_acp_binary,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page,
    import_image_copy, load_project_dir, save_project_dir,
};
use zonda_proto::{Command, Transaction};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zondad::{
    ChatAgentState, ChatAgentStatusRequest, ChatAttachmentInput, ChatPermissionAnswerRequest,
    ChatPromptRequest, ChatSetConfigRequest, ChatStartRequest, DaemonClient, DaemonConfig,
    DaemonError, RunningDaemon, WsEventStream, WsServerMessage, start_daemon,
};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);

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
        let status = ProcessCommand::new("cargo")
            .args(["build", "--package", "zonda-acp", "--bin", "zonda-mock-acp"])
            .current_dir(workspace_root)
            .status()
            .expect("build zonda-mock-acp binary");
        assert!(status.success());
        find_mock_acp_binary().expect("locate zonda-mock-acp")
    })
    .clone()
}

fn make_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = if (x + y) % 2 == 0 {
                [231, 164, 59, 255]
            } else {
                [140, 184, 197, 255]
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("rgba buffer");
    encode_png_bytes(&buf).expect("encode png")
}

struct Harness {
    tmp: TempDir,
    daemon: RunningDaemon,
    client: DaemonClient,
    project_dir: String,
    mock_bin_str: String,
    ws: WsEventStream,
}

async fn start_harness(project_name: &str) -> Harness {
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
        .new_project(project_name, Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");

    let mut ws = client
        .connect_ws(Some(Path::new(&project.project_dir)))
        .await
        .expect("connect WS");
    let hello = tokio::time::timeout(STEP_TIMEOUT, ws.next_message())
        .await
        .expect("hello timeout");
    assert!(matches!(hello, Some(Ok(WsServerMessage::Hello { .. }))));

    Harness {
        tmp,
        daemon,
        client,
        project_dir: project.project_dir,
        mock_bin_str,
        ws,
    }
}

impl Harness {
    fn mode_args(mode: &str) -> Vec<String> {
        vec!["--config-mode".to_string(), mode.to_string()]
    }

    async fn start_thread(&self, thread_id: &str, mode: &str) {
        self.client
            .start_chat_thread(&ChatStartRequest {
                project_dir: self.project_dir.clone(),
                profile: AgentProfileKind::Mock,
                thread_id: Some(thread_id.to_string()),
                title: Some(format!("Thread {thread_id}")),
                program: Some(self.mock_bin_str.clone()),
                args: Some(Self::mode_args(mode)),
            })
            .await
            .expect("start thread");
    }

    async fn next_ws(&mut self) -> WsServerMessage {
        tokio::time::timeout(STEP_TIMEOUT, self.ws.next_message())
            .await
            .expect("WS message arrives in time")
            .expect("WS stays open")
            .expect("WS message decodes")
    }

    async fn read_until_config_updated(&mut self, expected_thread: &str) -> WsServerMessage {
        loop {
            let msg = self.next_ws().await;
            if let WsServerMessage::ChatSessionConfigUpdated { ref thread_id, .. } = msg
                && thread_id == expected_thread
            {
                return msg;
            }
        }
    }

    async fn read_until_permission(
        &mut self,
        expected_thread: &str,
        expected_turn: &str,
    ) -> PermissionRequest {
        loop {
            match self.next_ws().await {
                WsServerMessage::PermissionRequest {
                    thread_id,
                    turn_id,
                    request,
                    ..
                } if thread_id == expected_thread && turn_id == expected_turn => {
                    return request;
                }
                WsServerMessage::AgentEvent {
                    thread_id,
                    turn_id,
                    event: AgentEvent::TurnCompleted { stop_reason },
                    ..
                } if thread_id == expected_thread && turn_id == expected_turn => {
                    panic!(
                        "expected PermissionRequest for {expected_thread}/{expected_turn}, \
                         but turn completed ({stop_reason:?}) without asking"
                    );
                }
                WsServerMessage::AgentEvent {
                    thread_id,
                    turn_id,
                    event: AgentEvent::TurnFailed { error },
                    ..
                } if thread_id == expected_thread && turn_id == expected_turn => {
                    panic!("turn failed before permission request: {error}");
                }
                _ => {}
            }
        }
    }

    async fn read_turn_to_end(
        &mut self,
        expected_thread: &str,
        expected_turn: &str,
        forbid_permission: bool,
    ) -> (String, StopReason) {
        let mut text = String::new();
        loop {
            match self.next_ws().await {
                WsServerMessage::AgentEvent {
                    thread_id,
                    turn_id,
                    event,
                    ..
                } if thread_id == expected_thread && turn_id == expected_turn => match event {
                    AgentEvent::MessageChunk { text: chunk } => text.push_str(&chunk),
                    AgentEvent::TurnCompleted { stop_reason } => return (text, stop_reason),
                    AgentEvent::TurnFailed { error } => panic!("turn failed: {error}"),
                    _ => {}
                },
                WsServerMessage::PermissionRequest {
                    thread_id,
                    turn_id,
                    request,
                    ..
                } if forbid_permission
                    && thread_id == expected_thread
                    && turn_id == expected_turn =>
                {
                    panic!("unexpected PermissionRequest when auto-approve expected: {request:?}");
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn agent_status_returns_session_config_and_prompt_capabilities_across_modes() {
    let h = start_harness("AgentStatusConfig").await;

    // 1. Full mode: modern configOptions + prompt capabilities.
    let full = h
        .client
        .chat_agent_status(&ChatAgentStatusRequest {
            project_dir: h.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            program: Some(h.mock_bin_str.clone()),
            args: Some(Harness::mode_args("full")),
        })
        .await
        .expect("agent status full");
    assert_eq!(full.state, ChatAgentState::Ready);
    let full_cfg = full
        .session_config
        .expect("full mode must return session_config");
    assert_eq!(
        full_cfg.model_option().map(|o| o.current_value.as_str()),
        Some("sonnet-4")
    );
    assert!(full_cfg.effort_option().is_some());
    assert!(full_cfg.mode_option().is_some());
    let full_caps = full
        .prompt_capabilities
        .expect("full mode must return prompt_capabilities");
    assert!(full_caps.image);
    assert!(full_caps.audio);
    assert!(full_caps.embedded_context);

    // 2. Legacy mode: models/modes mapped via LegacyModel / LegacyMode.
    let legacy = h
        .client
        .chat_agent_status(&ChatAgentStatusRequest {
            project_dir: h.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            program: Some(h.mock_bin_str.clone()),
            args: Some(Harness::mode_args("legacy")),
        })
        .await
        .expect("agent status legacy");
    assert_eq!(legacy.state, ChatAgentState::Ready);
    let legacy_cfg = legacy
        .session_config
        .expect("legacy mode must return session_config");
    assert_eq!(
        legacy_cfg.model_option().map(|o| o.mechanism),
        Some(SessionConfigMechanism::LegacyModel)
    );
    assert_eq!(
        legacy_cfg.mode_option().map(|o| o.mechanism),
        Some(SessionConfigMechanism::LegacyMode)
    );

    // 3. None mode: empty options list.
    let none = h
        .client
        .chat_agent_status(&ChatAgentStatusRequest {
            project_dir: h.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            program: Some(h.mock_bin_str.clone()),
            args: Some(Harness::mode_args("none")),
        })
        .await
        .expect("agent status none");
    assert_eq!(none.state, ChatAgentState::Ready);
    let none_opts_empty = none
        .session_config
        .as_ref()
        .is_none_or(|cfg| cfg.options.is_empty());
    assert!(
        none_opts_empty,
        "none mode must advertise zero config options"
    );

    h.daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn chat_config_updates_persists_broadcasts_ws_and_replays_on_session_respawn() {
    let mut h = start_harness("ChatConfigReplay").await;
    let thread_id = "thread-config";
    h.start_thread(thread_id, "full").await;

    // 1. Switch model to `opus-4` via POST /v1/chats/config.
    let model_resp = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            config_id: Some("model".to_string()),
            value: Some("opus-4".to_string()),
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("set model opus-4");
    assert_eq!(
        model_resp
            .session_config
            .model_option()
            .map(|o| o.current_value.as_str()),
        Some("opus-4")
    );
    assert_eq!(model_resp.preferences.model_id.as_deref(), Some("opus-4"));

    let ws_model = h.read_until_config_updated(thread_id).await;
    match ws_model {
        WsServerMessage::ChatSessionConfigUpdated {
            session_config,
            preferences,
            ..
        } => {
            assert_eq!(
                session_config
                    .model_option()
                    .map(|o| o.current_value.as_str()),
                Some("opus-4")
            );
            assert_eq!(preferences.model_id.as_deref(), Some("opus-4"));
        }
        other => panic!("expected ChatSessionConfigUpdated, got {other:?}"),
    }

    // 2. Pick a non-default effort choice for `opus-4` and a non-default mode choice.
    let effort_opt = model_resp
        .session_config
        .effort_option()
        .expect("opus-4 must expose effort option")
        .clone();
    let chosen_effort = effort_opt
        .options
        .iter()
        .find(|c| c.value != effort_opt.current_value)
        .unwrap_or(&effort_opt.options[0])
        .value
        .clone();
    let effort_resp = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            config_id: Some(effort_opt.id.clone()),
            value: Some(chosen_effort.clone()),
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("set effort");
    assert_eq!(
        effort_resp.preferences.effort_id.as_deref(),
        Some(chosen_effort.as_str())
    );
    let _ = h.read_until_config_updated(thread_id).await;

    let mode_opt = effort_resp
        .session_config
        .mode_option()
        .expect("full mode exposes mode option")
        .clone();
    let chosen_mode = mode_opt
        .options
        .iter()
        .find(|c| c.value != mode_opt.current_value)
        .unwrap_or(&mode_opt.options[0])
        .value
        .clone();
    let mode_resp = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            config_id: Some(mode_opt.id.clone()),
            value: Some(chosen_mode.clone()),
            fallback_permission_policy: None,
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("set mode");
    assert_eq!(
        mode_resp.preferences.mode_id.as_deref(),
        Some(chosen_mode.as_str())
    );
    let _ = h.read_until_config_updated(thread_id).await;

    // 3. Verify preferences persisted on disk.
    let loaded = h
        .client
        .get_chat_thread(Path::new(&h.project_dir), thread_id)
        .await
        .expect("get thread")
        .thread;
    assert_eq!(loaded.preferences.model_id.as_deref(), Some("opus-4"));
    assert_eq!(
        loaded.preferences.effort_id.as_deref(),
        Some(chosen_effort.as_str())
    );
    assert_eq!(
        loaded.preferences.mode_id.as_deref(),
        Some(chosen_mode.as_str())
    );

    // 4. Close the live ACP session, then send `[acp-echo-config]` so the daemon respawns a fresh
    //    ACP subprocess and replays saved preferences (model first, then effort, then mode).
    let closed = h
        .client
        .close_chat_thread(Path::new(&h.project_dir), thread_id)
        .await
        .expect("close live session");
    assert!(closed.closed);

    let ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "[acp-echo-config]".to_string(),
            attachments: Vec::new(),
            profile: Some(AgentProfileKind::Mock),
            program: Some(h.mock_bin_str.clone()),
            args: Some(Harness::mode_args("full")),
            workspace_context: None,
        })
        .await
        .expect("send respawn echo prompt");
    let (echoed, stop) = h.read_turn_to_end(thread_id, &ack.turn_id, true).await;
    assert_eq!(stop, StopReason::EndTurn);
    assert!(
        echoed.contains("opus-4")
            && echoed.contains(&chosen_effort)
            && echoed.contains(&chosen_mode),
        "respawned session must replay saved model/effort/mode, got: {echoed}"
    );

    h.daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn cautious_fallback_auto_approve_handles_normal_risky_reject_only_and_acp_modes() {
    let mut h = start_harness("FallbackAutoApprove").await;

    // --- Part A: `--config-mode none` (agent advertises no ACP modes) ---
    let none_thread = "thread-none";
    h.start_thread(none_thread, "none").await;

    // Enable cautious fallback AutoApprove.
    let cfg_resp = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: Some(FallbackPermissionPolicy::AutoApprove),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("enable fallback auto_approve");
    assert_eq!(
        cfg_resp.preferences.fallback_permission_policy,
        FallbackPermissionPolicy::AutoApprove
    );
    let _ = h.read_until_config_updated(none_thread).await;

    // 1. Normal `[permission]` (AllowOnce first) auto-approves WITHOUT emitting a WS prompt.
    let safe_ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            prompt: "[permission] safe edit".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send safe permission prompt");
    let (safe_text, safe_stop) = h
        .read_turn_to_end(none_thread, &safe_ack.turn_id, true)
        .await;
    assert_eq!(safe_stop, StopReason::EndTurn);
    assert!(
        safe_text.contains("Permission granted"),
        "expected cautious auto-approve to grant normal request, got: {safe_text}"
    );

    // 2. Risky `[permission-risky]` (refusal listed FIRST) MUST STILL prompt over WS.
    let risky_ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            prompt: "[permission-risky] dangerous".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send risky prompt");
    let risky_req = h
        .read_until_permission(none_thread, &risky_ack.turn_id)
        .await;
    assert!(matches!(
        risky_req.options.first().map(|o| o.kind),
        Some(PermissionOptionKind::RejectOnce | PermissionOptionKind::RejectAlways)
    ));
    h.client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            request_id: risky_req.request_id,
            option_id: Some(risky_req.options[0].option_id.clone()),
        })
        .await
        .expect("deny risky prompt");
    let (_, risky_stop) = h
        .read_turn_to_end(none_thread, &risky_ack.turn_id, true)
        .await;
    assert_eq!(risky_stop, StopReason::EndTurn);

    // 3. Reject-only `[permission-reject-only]` (no allow option) MUST STILL prompt over WS.
    let ro_ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            prompt: "[permission-reject-only] blocked".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send reject-only prompt");
    let ro_req = h.read_until_permission(none_thread, &ro_ack.turn_id).await;
    h.client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            request_id: ro_req.request_id,
            option_id: Some(ro_req.options[0].option_id.clone()),
        })
        .await
        .expect("answer reject-only prompt");
    let (_, ro_stop) = h.read_turn_to_end(none_thread, &ro_ack.turn_id, true).await;
    assert_eq!(ro_stop, StopReason::EndTurn);

    // 4. Switching fallback policy back to Ask prompts again on normal `[permission]`.
    let ask_resp = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: Some(FallbackPermissionPolicy::Ask),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("restore Ask policy");
    assert_eq!(
        ask_resp.preferences.fallback_permission_policy,
        FallbackPermissionPolicy::Ask
    );
    let _ = h.read_until_config_updated(none_thread).await;

    let ask_ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            prompt: "[permission] ask again".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt under Ask");
    let ask_req = h.read_until_permission(none_thread, &ask_ack.turn_id).await;
    h.client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: none_thread.to_string(),
            request_id: ask_req.request_id,
            option_id: Some("allow".to_string()),
        })
        .await
        .expect("approve ask prompt");
    let (_, ask_stop) = h
        .read_turn_to_end(none_thread, &ask_ack.turn_id, true)
        .await;
    assert_eq!(ask_stop, StopReason::EndTurn);

    // --- Part B: `--config-mode full` (agent advertises ACP modes) ---
    // Fallback AutoApprove must stay INACTIVE when the agent exposes ACP modes.
    let full_thread = "thread-full-modes";
    h.start_thread(full_thread, "full").await;
    let _ = h
        .client
        .set_chat_config(&ChatSetConfigRequest {
            project_dir: h.project_dir.clone(),
            thread_id: full_thread.to_string(),
            config_id: None,
            value: None,
            fallback_permission_policy: Some(FallbackPermissionPolicy::AutoApprove),
            profile: None,
            program: None,
            args: None,
        })
        .await
        .expect("set fallback auto_approve on full-mode thread");
    let _ = h.read_until_config_updated(full_thread).await;

    let full_perm_ack = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: full_thread.to_string(),
            prompt: "[permission] must still ask in full mode".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send full-mode permission prompt");
    let full_req = h
        .read_until_permission(full_thread, &full_perm_ack.turn_id)
        .await;
    h.client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: full_thread.to_string(),
            request_id: full_req.request_id,
            option_id: Some("allow".to_string()),
        })
        .await
        .expect("approve full-mode prompt");
    let (_, full_stop) = h
        .read_turn_to_end(full_thread, &full_perm_ack.turn_id, true)
        .await;
    assert_eq!(full_stop, StopReason::EndTurn);

    h.daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn prompt_attachments_local_smart_media_copy_doc_empty_prompt_and_adversarial_guards() {
    let mut h = start_harness("ChatAttachments").await;
    let canonical_project = PathBuf::from(&h.project_dir);

    // Seed project with a Composition, Deliverable, SmartMedia (`media-hero`), and CopyDoc (`copy-brief`).
    let scratch = h.tmp.path().join("scratch");
    fs::create_dir_all(&scratch).expect("mkdir scratch");

    let smart_src = scratch.join("hero_source.png");
    let smart_src_bytes = make_png_bytes(32, 32);
    fs::write(&smart_src, &smart_src_bytes).expect("write hero_source.png");

    let local_png = scratch.join("local_ref.png");
    let local_png_bytes = make_png_bytes(24, 24);
    fs::write(&local_png, &local_png_bytes).expect("write local_ref.png");

    let local_txt = scratch.join("notes.txt");
    let local_txt_bytes = b"Keep contrast crisp and corners square.\n".to_vec();
    fs::write(&local_txt, &local_txt_bytes).expect("write notes.txt");

    {
        let (_, mut proj) = load_project_dir(&canonical_project).expect("load project");
        let media = import_image_copy(&canonical_project, &smart_src, "media-hero", None)
            .expect("import smart media");
        proj.media.insert(media.id.clone(), media);
        proj.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Poster".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Page 1".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(19, 17, 18, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        proj.deliverables.insert(
            "deliv-1".to_string(),
            Deliverable {
                id: "deliv-1".to_string(),
                name: "Poster Master".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                width: 320,
                height: 240,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&canonical_project, &proj).expect("save seeded project");
    }

    // Create a CopyDoc through the canonical Command Bus so zondad's mirror & docs/ stay in sync.
    let tx_doc = Transaction::single(
        "Create brief copy doc",
        Command::CreateCopyDoc {
            deliverable_id: "deliv-1".to_string(),
            copy_doc: CopyDoc {
                id: "copy-brief".to_string(),
                title: "Launch Brief".to_string(),
                path: "docs/brief.md".to_string(),
                language: Some("en".to_string()),
            },
            content: "# Launch Brief\n\nTarget 120Hz tactile studio aesthetic.\n".to_string(),
        },
    )
    .expect("build CreateCopyDoc tx");
    h.client
        .dispatch_tx(&canonical_project, tx_doc)
        .await
        .expect("dispatch CreateCopyDoc");

    let thread_id = "thread-attach";
    h.start_thread(thread_id, "full").await;

    // 1. Prompt with all 3 attachment kinds (`LocalFile`, `ProjectSmartMedia`, `ProjectCopyDoc`).
    let ack1 = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "Review these 3 attachments.".to_string(),
            attachments: vec![
                ChatAttachmentInput::LocalFile {
                    path: local_png.to_string_lossy().into_owned(),
                },
                ChatAttachmentInput::ProjectSmartMedia {
                    asset_id: "media-hero".to_string(),
                },
                ChatAttachmentInput::ProjectCopyDoc {
                    doc_id: "copy-brief".to_string(),
                },
            ],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("send prompt with 3 attachments");
    let (reply1, stop1) = h.read_turn_to_end(thread_id, &ack1.turn_id, true).await;
    assert_eq!(stop1, StopReason::EndTurn);
    assert!(
        reply1.contains("image") && reply1.contains("resource"),
        "expected mock reply to echo image and resource blocks, got: {reply1}"
    );

    let thread_after_1 = h
        .client
        .get_chat_thread(&canonical_project, thread_id)
        .await
        .expect("get thread")
        .thread;
    assert_eq!(thread_after_1.turns.len(), 1);
    let turn1 = &thread_after_1.turns[0];
    assert_eq!(turn1.status, TurnStatus::Completed);
    assert_eq!(turn1.attachments.len(), 3);
    assert_eq!(
        turn1.attachments[0].source_kind,
        AttachmentSourceKind::LocalFile
    );
    assert_eq!(
        turn1.attachments[1].source_kind,
        AttachmentSourceKind::ProjectSmartMedia
    );
    assert_eq!(turn1.attachments[1].asset_id.as_deref(), Some("media-hero"));
    assert_eq!(
        turn1.attachments[2].source_kind,
        AttachmentSourceKind::ProjectCopyDoc
    );
    assert_eq!(turn1.attachments[2].doc_id.as_deref(), Some("copy-brief"));

    // Persisted JSON on disk must never contain inline base64 data.
    let raw_thread_json = fs::read_to_string(
        canonical_project
            .join(".zonda")
            .join("chats")
            .join(format!("{thread_id}.json")),
    )
    .expect("read thread json on disk");
    assert!(
        !raw_thread_json.contains("data_base64"),
        "persisted chat thread must not store base64 attachment payloads"
    );

    // 2. Attachments-only prompt (empty prompt string) must succeed.
    let ack2 = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: String::new(),
            attachments: vec![ChatAttachmentInput::LocalFile {
                path: local_txt.to_string_lossy().into_owned(),
            }],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect("attachments-only prompt must succeed");
    let (_, stop2) = h.read_turn_to_end(thread_id, &ack2.turn_id, true).await;
    assert_eq!(stop2, StopReason::EndTurn);

    // 3. Adversarial guards:
    // 3a. Empty prompt AND empty attachments -> HTTP 400.
    let empty_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "   ".to_string(),
            attachments: Vec::new(),
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("empty prompt with no attachments must fail");
    assert!(
        matches!(empty_err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400, got {empty_err:?}"
    );

    // 3b. `../` path traversal in LocalFile -> HTTP 400.
    let traversal_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "check".to_string(),
            attachments: vec![ChatAttachmentInput::LocalFile {
                path: format!("{}/../scratch/notes.txt", scratch.display()),
            }],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("traversal path must be rejected");
    assert!(
        matches!(traversal_err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 for traversal, got {traversal_err:?}"
    );

    // 3c. Non-regular file (directory) in LocalFile -> HTTP 400.
    let dir_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "check".to_string(),
            attachments: vec![ChatAttachmentInput::LocalFile {
                path: scratch.to_string_lossy().into_owned(),
            }],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("directory attachment must be rejected");
    assert!(
        matches!(dir_err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 for directory, got {dir_err:?}"
    );

    // 3d. > MAX_ATTACHMENTS_PER_PROMPT (13 attachments) -> HTTP 400.
    let too_many: Vec<ChatAttachmentInput> = (0..=MAX_ATTACHMENTS_PER_PROMPT)
        .map(|_| ChatAttachmentInput::LocalFile {
            path: local_txt.to_string_lossy().into_owned(),
        })
        .collect();
    assert_eq!(too_many.len(), 13);
    let count_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "too many".to_string(),
            attachments: too_many,
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("13 attachments must be rejected");
    assert!(
        matches!(count_err, DaemonError::HttpStatus { status: 400, .. }),
        "expected HTTP 400 for > MAX_ATTACHMENTS_PER_PROMPT, got {count_err:?}"
    );

    // 3e. Missing project SmartMedia and missing project CopyDoc -> HTTP 404.
    let missing_media_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "missing media".to_string(),
            attachments: vec![ChatAttachmentInput::ProjectSmartMedia {
                asset_id: "media-does-not-exist".to_string(),
            }],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("missing SmartMedia must return 404");
    assert!(
        matches!(
            missing_media_err,
            DaemonError::HttpStatus { status: 404, .. }
        ),
        "expected HTTP 404 for missing SmartMedia, got {missing_media_err:?}"
    );

    let missing_doc_err = h
        .client
        .send_chat_prompt(&ChatPromptRequest {
            project_dir: h.project_dir.clone(),
            thread_id: thread_id.to_string(),
            prompt: "missing doc".to_string(),
            attachments: vec![ChatAttachmentInput::ProjectCopyDoc {
                doc_id: "copy-does-not-exist".to_string(),
            }],
            profile: None,
            program: None,
            args: None,
            workspace_context: None,
        })
        .await
        .expect_err("missing CopyDoc must return 404");
    assert!(
        matches!(missing_doc_err, DaemonError::HttpStatus { status: 404, .. }),
        "expected HTTP 404 for missing CopyDoc, got {missing_doc_err:?}"
    );

    // 3f. Symlink escape inside project `docs/` pointing outside project root must be rejected.
    #[cfg(unix)]
    {
        let outside_secret = h.tmp.path().join("outside_secret.md");
        fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_PROJECT").expect("write outside secret");
        let symlink_doc = canonical_project.join("docs").join("escape.md");
        std::os::unix::fs::symlink(&outside_secret, &symlink_doc)
            .expect("create escaping symlink in docs/");

        // Register the escaping CopyDoc in zonda.json on disk.
        let (_, mut proj) = load_project_dir(&canonical_project).expect("reload project");
        proj.deliverables
            .get_mut("deliv-1")
            .expect("deliv-1")
            .copy_docs
            .push(CopyDoc {
                id: "copy-escape".to_string(),
                title: "Escaping Symlink".to_string(),
                path: "docs/escape.md".to_string(),
                language: Some("en".to_string()),
            });
        save_project_dir(&canonical_project, &proj).expect("save project with symlink doc");

        let symlink_err = h
            .client
            .send_chat_prompt(&ChatPromptRequest {
                project_dir: h.project_dir.clone(),
                thread_id: thread_id.to_string(),
                prompt: "read escaped symlink".to_string(),
                attachments: vec![ChatAttachmentInput::ProjectCopyDoc {
                    doc_id: "copy-escape".to_string(),
                }],
                profile: None,
                program: None,
                args: None,
                workspace_context: None,
            })
            .await
            .expect_err("symlink escape inside project docs/ must be rejected");
        assert!(
            matches!(
                symlink_err,
                DaemonError::HttpStatus {
                    status: 400 | 403 | 404,
                    ..
                }
            ),
            "expected HTTP 400/403/404 for symlink escape, got {symlink_err:?}"
        );
    }

    // 4. Non-destructive invariant: source files on disk remain byte-for-byte unmutated.
    assert_eq!(
        fs::read(&smart_src).expect("read hero_source.png"),
        smart_src_bytes
    );
    assert_eq!(
        fs::read(&local_png).expect("read local_ref.png"),
        local_png_bytes
    );
    assert_eq!(
        fs::read(&local_txt).expect("read notes.txt"),
        local_txt_bytes
    );

    h.daemon.shutdown().await.expect("shutdown");
}
