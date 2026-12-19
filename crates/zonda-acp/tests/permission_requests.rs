//! An agent that asks permission mid-turn waits for the answer, and only an answer it offered
//! is passed back to it.

use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use zonda_acp::{
    AcpError, AcpSession, AgentEvent, AgentProfile, AgentProfileKind, PermissionDecision,
    PermissionOptionKind, PermissionRequest, PromptTurnHandle, StopReason, ToolCallStatus,
    TurnItem,
};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);

fn mock_acp_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-acp"))
}

async fn spawn_mock(tmp: &TempDir) -> AcpSession {
    let profile = AgentProfile::custom(AgentProfileKind::Mock, mock_acp_bin(), Vec::new());
    AcpSession::spawn(&profile, tmp.path(), Vec::new())
        .await
        .expect("spawn mock agent")
}

async fn next_item(turn: &mut PromptTurnHandle) -> Option<TurnItem> {
    tokio::time::timeout(STEP_TIMEOUT, turn.next_item())
        .await
        .expect("turn item arrives in time")
        .map(|item| item.expect("turn item is not an error"))
}

/// Reads the turn up to the agent's question.
async fn read_until_permission(turn: &mut PromptTurnHandle) -> PermissionRequest {
    loop {
        match next_item(turn).await.expect("turn asks before it ends") {
            TurnItem::Permission(request) => return request,
            TurnItem::Event(_) => {}
        }
    }
}

/// Reads the rest of the turn: the assistant's text, the tool call's last status and how the
/// turn stopped.
async fn read_to_end(
    turn: &mut PromptTurnHandle,
) -> (String, Option<ToolCallStatus>, Option<StopReason>) {
    let mut text = String::new();
    let mut tool_status = None;
    let mut stop = None;
    while let Some(item) = next_item(turn).await {
        match item {
            TurnItem::Event(AgentEvent::MessageChunk { text: chunk }) => text.push_str(&chunk),
            TurnItem::Event(AgentEvent::ToolCallUpdate(update)) => tool_status = update.status,
            TurnItem::Event(AgentEvent::TurnCompleted { stop_reason }) => stop = Some(stop_reason),
            TurnItem::Event(_) => {}
            TurnItem::Permission(request) => panic!("unexpected second question: {request:?}"),
        }
    }
    (text, tool_status, stop)
}

#[tokio::test]
async fn the_agent_waits_for_the_answer_and_acts_on_the_chosen_option() {
    let tmp = TempDir::new().expect("tempdir");
    let session = spawn_mock(&tmp).await;

    let mut turn = session
        .start_prompt("[permission] write the notes")
        .await
        .expect("start prompt");
    let request = read_until_permission(&mut turn).await;
    assert_eq!(request.title.as_deref(), Some("Write notes.txt"));
    assert_eq!(request.kind.as_deref(), Some("edit"));
    assert!(request.tool_call_id.ends_with("-perm"));
    let offered: Vec<_> = request
        .options
        .iter()
        .map(|o| (o.option_id.as_str(), o.kind))
        .collect();
    assert_eq!(
        offered,
        [
            ("allow", PermissionOptionKind::AllowOnce),
            ("allow_always", PermissionOptionKind::AllowAlways),
            ("reject", PermissionOptionKind::RejectOnce),
        ]
    );

    // The agent is blocked on the question: nothing more arrives until it is answered.
    let waited = tokio::time::timeout(Duration::from_millis(250), turn.next_item()).await;
    assert!(waited.is_err(), "the turn went on without an answer");

    session
        .respond_permission(
            &request.request_id,
            &PermissionDecision::Selected {
                option_id: "allow".to_string(),
            },
        )
        .await
        .expect("answer accepted");
    let (text, tool_status, stop) = read_to_end(&mut turn).await;
    assert_eq!(text, "Permission granted (allow).");
    assert_eq!(tool_status, Some(ToolCallStatus::Completed));
    assert_eq!(stop, Some(StopReason::EndTurn));

    // The same session asks again on the next turn, and a refusal is passed on as one.
    let mut turn = session
        .start_prompt("[permission] and again")
        .await
        .expect("start second prompt");
    let request = read_until_permission(&mut turn).await;
    session
        .respond_permission(
            &request.request_id,
            &PermissionDecision::Selected {
                option_id: "reject".to_string(),
            },
        )
        .await
        .expect("refusal accepted");
    let (text, tool_status, stop) = read_to_end(&mut turn).await;
    assert_eq!(text, "Permission denied (reject).");
    assert_eq!(tool_status, Some(ToolCallStatus::Failed));
    assert_eq!(stop, Some(StopReason::EndTurn));

    session.close().await.expect("close session");
}

#[tokio::test]
async fn only_an_offered_option_is_accepted_and_only_once() {
    let tmp = TempDir::new().expect("tempdir");
    let session = spawn_mock(&tmp).await;
    let mut turn = session
        .start_prompt("[permission]")
        .await
        .expect("start prompt");
    let request = read_until_permission(&mut turn).await;

    let made_up = session
        .respond_permission(
            &request.request_id,
            &PermissionDecision::Selected {
                option_id: "allow_everything_forever".to_string(),
            },
        )
        .await;
    assert!(
        matches!(
            &made_up,
            Err(AcpError::PermissionOptionNotOffered { option_id })
                if option_id == "allow_everything_forever"
        ),
        "got {made_up:?}"
    );

    let unknown = session
        .respond_permission("perm-999", &PermissionDecision::Cancelled)
        .await;
    assert!(
        matches!(&unknown, Err(AcpError::UnknownPermissionRequest { request_id }) if request_id == "perm-999"),
        "got {unknown:?}"
    );

    // Neither rejected answer reached the agent or used up the request.
    let waited = tokio::time::timeout(Duration::from_millis(250), turn.next_item()).await;
    assert!(waited.is_err(), "a rejected answer reached the agent");

    let allow_always = PermissionDecision::Selected {
        option_id: "allow_always".to_string(),
    };
    session
        .respond_permission(&request.request_id, &allow_always)
        .await
        .expect("offered option accepted");
    let again = session
        .respond_permission(&request.request_id, &allow_always)
        .await;
    assert!(
        matches!(again, Err(AcpError::UnknownPermissionRequest { .. })),
        "a request is answered once, got {again:?}"
    );

    let (text, _, stop) = read_to_end(&mut turn).await;
    assert_eq!(text, "Permission granted (allow_always).");
    assert_eq!(stop, Some(StopReason::EndTurn));
    session.close().await.expect("close session");
}

#[tokio::test]
async fn cancelling_the_turn_answers_the_open_question_as_cancelled() {
    let tmp = TempDir::new().expect("tempdir");
    let session = spawn_mock(&tmp).await;
    let mut turn = session
        .start_prompt("[permission]")
        .await
        .expect("start prompt");
    let request = read_until_permission(&mut turn).await;

    session.cancel().await.expect("cancel turn");
    let (text, tool_status, stop) = read_to_end(&mut turn).await;
    assert_eq!(text, "Permission request cancelled.");
    assert_eq!(tool_status, Some(ToolCallStatus::Cancelled));
    assert_eq!(stop, Some(StopReason::Cancelled));

    let late = session
        .respond_permission(
            &request.request_id,
            &PermissionDecision::Selected {
                option_id: "allow".to_string(),
            },
        )
        .await;
    assert!(
        matches!(late, Err(AcpError::UnknownPermissionRequest { .. })),
        "an answer after the cancel must not reach the agent, got {late:?}"
    );
    session.close().await.expect("close session");
}

#[tokio::test]
async fn a_caller_that_reads_only_events_declines_instead_of_hanging() {
    let tmp = TempDir::new().expect("tempdir");
    let session = spawn_mock(&tmp).await;
    let turn = session
        .start_prompt("[permission]")
        .await
        .expect("start prompt");

    let (events, stop) = tokio::time::timeout(STEP_TIMEOUT, turn.collect_events())
        .await
        .expect("the turn ends without anyone answering")
        .expect("collect events");
    assert_eq!(stop, StopReason::EndTurn);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageChunk { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Permission request cancelled.");

    // The session is still usable for an ordinary turn afterwards.
    let turn = session.start_prompt("hello").await.expect("next prompt");
    let (_, stop) = turn.collect_events().await.expect("collect next turn");
    assert_eq!(stop, StopReason::EndTurn);
    session.close().await.expect("close session");
}
