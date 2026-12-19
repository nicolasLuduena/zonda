//! A permission request from an agent reaches WebSocket subscribers, and
//! `POST /v1/chats/permission` carries the person's answer back to the agent.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AgentEvent, AgentProfileKind, PermissionOptionKind, PermissionRequest, StopReason,
    ToolCallStatus, TurnStatus, find_mock_acp_binary,
};
use zondad::{
    ChatPermissionAnswerRequest, ChatPromptRequest, ChatStartRequest, DaemonClient, DaemonConfig,
    DaemonError, RunningDaemon, WsEventStream, WsServerMessage, start_daemon,
};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const THREAD: &str = "permission-thread";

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

struct Harness {
    _tmp: TempDir,
    _daemon: RunningDaemon,
    client: DaemonClient,
    project_dir: String,
    ws: WsEventStream,
}

/// A daemon with one project, a chat thread on the mock agent, and a WebSocket subscribed to
/// that project.
async fn start() -> Harness {
    let mock_bin = ensure_mock_acp_binary();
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
        .new_project("Permission", Some(&tmp.path().join("proj")), None, None)
        .await
        .expect("create project");

    let mut ws = client
        .connect_ws(Some(Path::new(&project.project_dir)))
        .await
        .expect("connect WS");
    let hello = ws.next_message().await;
    assert!(matches!(hello, Some(Ok(WsServerMessage::Hello { .. }))));

    client
        .start_chat_thread(&ChatStartRequest {
            project_dir: project.project_dir.clone(),
            profile: AgentProfileKind::Mock,
            thread_id: Some(THREAD.to_string()),
            title: None,
            program: Some(mock_bin.to_string_lossy().into_owned()),
            args: None,
        })
        .await
        .expect("start thread");

    Harness {
        _tmp: tmp,
        _daemon: daemon,
        client,
        project_dir: project.project_dir,
        ws,
    }
}

impl Harness {
    async fn prompt(&self, prompt: &str) -> String {
        self.client
            .send_chat_prompt(&ChatPromptRequest {
                project_dir: self.project_dir.clone(),
                thread_id: THREAD.to_string(),
                prompt: prompt.to_string(),
                attachments: Vec::new(),
                profile: None,
                program: None,
                args: None,
                workspace_context: None,
            })
            .await
            .expect("send prompt")
            .turn_id
    }

    async fn next_message(&mut self) -> WsServerMessage {
        tokio::time::timeout(STEP_TIMEOUT, self.ws.next_message())
            .await
            .expect("WS message arrives in time")
            .expect("WS stays open")
            .expect("WS message decodes")
    }

    /// Reads the stream up to the agent's question for `turn_id`.
    async fn read_until_permission(&mut self, turn_id: &str) -> PermissionRequest {
        loop {
            if let WsServerMessage::PermissionRequest {
                project_dir,
                thread_id,
                turn_id: asked_in,
                request,
            } = self.next_message().await
            {
                assert_eq!(project_dir, self.project_dir);
                assert_eq!(thread_id, THREAD);
                assert_eq!(asked_in, turn_id);
                return request;
            }
        }
    }

    /// Reads the rest of the turn: the assistant's text and how the turn stopped.
    async fn read_to_end(&mut self) -> (String, StopReason) {
        let mut text = String::new();
        loop {
            match self.next_message().await {
                WsServerMessage::AgentEvent { event, .. } => match event {
                    AgentEvent::MessageChunk { text: chunk } => text.push_str(&chunk),
                    AgentEvent::TurnCompleted { stop_reason } => return (text, stop_reason),
                    AgentEvent::TurnFailed { error } => panic!("turn failed: {error}"),
                    AgentEvent::ThoughtChunk { .. }
                    | AgentEvent::ToolCall(_)
                    | AgentEvent::ToolCallUpdate(_)
                    | AgentEvent::ConfigOptionsUpdated { .. }
                    | AgentEvent::CurrentModeUpdated { .. } => {}
                },
                WsServerMessage::PermissionRequest { request, .. } => {
                    panic!("unexpected second question: {request:?}")
                }
                _ => {}
            }
        }
    }

    fn answer(&self, request_id: &str, option_id: Option<&str>) -> ChatPermissionAnswerRequest {
        ChatPermissionAnswerRequest {
            project_dir: self.project_dir.clone(),
            thread_id: THREAD.to_string(),
            request_id: request_id.to_string(),
            option_id: option_id.map(ToOwned::to_owned),
        }
    }
}

#[tokio::test]
async fn a_question_reaches_subscribers_and_the_answer_reaches_the_agent() {
    let mut h = start().await;

    let turn_id = h.prompt("[permission] write the notes").await;
    let request = h.read_until_permission(&turn_id).await;
    assert_eq!(request.title.as_deref(), Some("Write notes.txt"));
    let kinds: Vec<_> = request.options.iter().map(|o| o.kind).collect();
    assert_eq!(
        kinds,
        [
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::AllowAlways,
            PermissionOptionKind::RejectOnce,
        ]
    );

    // An option the agent did not offer is refused and leaves the question open.
    let made_up = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, Some("allow_everything")))
        .await
        .expect_err("an option that was not offered must be refused");
    assert!(
        matches!(made_up, DaemonError::HttpStatus { status: 400, .. }),
        "got {made_up:?}"
    );

    let answered = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, Some("allow")))
        .await
        .expect("answer the question");
    assert!(answered.answered);
    assert_eq!(answered.request_id, request.request_id);

    let (text, stop) = h.read_to_end().await;
    assert_eq!(text, "Permission granted (allow).");
    assert_eq!(stop, StopReason::EndTurn);

    // The question is closed: a second answer changes nothing and is not an error.
    let again = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, Some("reject")))
        .await
        .expect("a late answer is not an error");
    assert!(!again.answered);

    // The turn is persisted like any other, with the tool call the answer allowed.
    let thread = h
        .client
        .get_chat_thread(Path::new(&h.project_dir), THREAD)
        .await
        .expect("load thread")
        .thread;
    let turn = thread.turns.last().expect("one turn");
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.assistant_text, "Permission granted (allow).");
    assert_eq!(
        turn.steps.first().map(|step| step.status),
        Some(ToolCallStatus::Completed)
    );
}

#[tokio::test]
async fn a_refusal_and_a_dismissal_are_passed_on_and_cancel_closes_the_question() {
    let mut h = start().await;

    let turn_id = h.prompt("[permission] first").await;
    let request = h.read_until_permission(&turn_id).await;
    let refused = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, Some("reject")))
        .await
        .expect("refuse");
    assert!(refused.answered);
    let (text, stop) = h.read_to_end().await;
    assert_eq!(text, "Permission denied (reject).");
    assert_eq!(stop, StopReason::EndTurn);

    // No option at all leaves the question unanswered, which the agent hears as "cancelled".
    let turn_id = h.prompt("[permission] second").await;
    let request = h.read_until_permission(&turn_id).await;
    let dismissed = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, None))
        .await
        .expect("dismiss");
    assert!(dismissed.answered);
    let (text, stop) = h.read_to_end().await;
    assert_eq!(text, "Permission request cancelled.");
    assert_eq!(stop, StopReason::EndTurn);

    // Cancelling the turn closes the open question, so a late answer finds nothing to answer.
    let turn_id = h.prompt("[permission] third").await;
    let request = h.read_until_permission(&turn_id).await;
    let cancel = h
        .client
        .cancel_chat_turn(Path::new(&h.project_dir), THREAD)
        .await
        .expect("cancel turn");
    assert!(cancel.cancelled);
    let (_, stop) = h.read_to_end().await;
    assert_eq!(stop, StopReason::Cancelled);
    let late = h
        .client
        .chat_answer_permission(&h.answer(&request.request_id, Some("allow")))
        .await
        .expect("a late answer is not an error");
    assert!(!late.answered);
}

#[tokio::test]
async fn answers_are_refused_for_unknown_threads_and_paths_outside_a_project() {
    let h = start().await;

    let unknown_thread = h
        .client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: "no-such-thread".to_string(),
            request_id: "perm-1".to_string(),
            option_id: Some("allow".to_string()),
        })
        .await
        .expect_err("an unknown thread must be refused");
    assert!(
        matches!(unknown_thread, DaemonError::HttpStatus { status: 404, .. }),
        "got {unknown_thread:?}"
    );

    // A thread with no turn running has no open question.
    let idle = h
        .client
        .chat_answer_permission(&h.answer("perm-1", Some("allow")))
        .await
        .expect("an idle thread is not an error");
    assert!(!idle.answered);

    let traversal = h
        .client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: format!("{}/../proj", h.project_dir),
            thread_id: THREAD.to_string(),
            request_id: "perm-1".to_string(),
            option_id: Some("allow".to_string()),
        })
        .await
        .expect_err("a traversal path must be rejected");
    assert!(
        matches!(traversal, DaemonError::HttpStatus { status: 400, .. }),
        "got {traversal:?}"
    );

    let bad_thread_id = h
        .client
        .chat_answer_permission(&ChatPermissionAnswerRequest {
            project_dir: h.project_dir.clone(),
            thread_id: "../escape".to_string(),
            request_id: "perm-1".to_string(),
            option_id: None,
        })
        .await
        .expect_err("a thread id that is a path must be rejected");
    assert!(
        matches!(bad_thread_id, DaemonError::HttpStatus { status: 400, .. }),
        "got {bad_thread_id:?}"
    );
}
