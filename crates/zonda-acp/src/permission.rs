//! Permission requests: an agent asking the person whether it may run a tool.
//!
//! An ACP agent sends `session/request_permission` to its client in the middle of a turn and
//! waits for the answer. Everything in such a request is written by the agent, so it is parsed
//! with fixed bounds and only the option ids the agent itself offered are accepted back.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Most options one request may offer; the rest are dropped.
pub const MAX_PERMISSION_OPTIONS: usize = 8;
/// Most requests one session may have waiting for an answer; the rest are declined.
pub const MAX_PENDING_PERMISSIONS: usize = 16;
const MAX_ID_BYTES: usize = 256;
const MAX_OPTION_NAME_CHARS: usize = 80;
const MAX_TITLE_CHARS: usize = 240;

/// What choosing an option means, as the agent declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionOptionKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "allow_once" => Some(Self::AllowOnce),
            "allow_always" => Some(Self::AllowAlways),
            "reject_once" => Some(Self::RejectOnce),
            "reject_always" => Some(Self::RejectAlways),
            _ => None,
        }
    }
}

/// One answer the agent offers to its own request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionOption {
    pub option_id: String,
    /// The agent's own wording for this option.
    pub name: String,
    pub kind: PermissionOptionKind,
}

/// An agent's question, waiting for [`crate::AcpSession::respond_permission`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRequest {
    /// Assigned by the session; names this request when answering it.
    pub request_id: String,
    pub tool_call_id: String,
    /// What the agent wants to do, in its own words, when it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub options: Vec<PermissionOption>,
}

/// The answer to a [`PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum PermissionDecision {
    /// One of the options the request offered.
    Selected { option_id: String },
    /// No answer: the turn was cancelled, or nobody could be asked.
    Cancelled,
}

impl PermissionDecision {
    /// The `result` of the JSON-RPC response that carries this decision to the agent.
    pub(crate) fn to_rpc_result(&self) -> Value {
        match self {
            Self::Selected { option_id } => json!({
                "outcome": { "outcome": "selected", "optionId": option_id }
            }),
            Self::Cancelled => json!({ "outcome": { "outcome": "cancelled" } }),
        }
    }
}

/// One item of a prompt turn's stream: something the agent did, or something it asks.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnItem {
    Event(crate::protocol::AgentEvent),
    Permission(PermissionRequest),
}

/// Reads the `params` of a `session/request_permission` request. `None` when the request names
/// no tool call or offers no option this client understands, in which case it is declined.
pub(crate) fn parse_permission_request(
    params: &Value,
    request_id: String,
) -> Option<PermissionRequest> {
    let tool_call = params.get("toolCall").and_then(Value::as_object)?;
    let tool_call_id = tool_call
        .get("toolCallId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_ID_BYTES)?
        .to_string();
    let title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .map(|raw| clean_text(raw, MAX_TITLE_CHARS))
        .filter(|title| !title.is_empty());
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| kind.len() <= MAX_ID_BYTES)
        .map(ToOwned::to_owned);

    let mut options: Vec<PermissionOption> = Vec::new();
    for raw in params.get("options").and_then(Value::as_array)? {
        if options.len() >= MAX_PERMISSION_OPTIONS {
            break;
        }
        let Some(option_id) = raw
            .get("optionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= MAX_ID_BYTES)
        else {
            continue;
        };
        let Some(kind) = raw
            .get("kind")
            .and_then(Value::as_str)
            .and_then(PermissionOptionKind::parse)
        else {
            continue;
        };
        if options.iter().any(|seen| seen.option_id == option_id) {
            continue;
        }
        let name = raw
            .get("name")
            .and_then(Value::as_str)
            .map(|raw| clean_text(raw, MAX_OPTION_NAME_CHARS))
            .unwrap_or_default();
        options.push(PermissionOption {
            option_id: option_id.to_string(),
            name,
            kind,
        });
    }
    if options.is_empty() {
        return None;
    }

    Some(PermissionRequest {
        request_id,
        tool_call_id,
        title,
        kind,
        options,
    })
}

/// One line of at most `max_chars`, without control characters.
fn clean_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    let mut last_was_space = true;
    for ch in raw.chars() {
        let ch = if ch.is_whitespace() { ' ' } else { ch };
        if ch.is_control() || (ch == ' ' && last_was_space) {
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        last_was_space = ch == ' ';
        out.push(ch);
        count = count.saturating_add(1);
    }
    let mut out = out.trim_end().to_string();
    if truncated {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(id: &str, kind: &str) -> Value {
        json!({ "optionId": id, "name": format!("Name of {id}"), "kind": kind })
    }

    #[test]
    fn a_standard_request_is_read_with_its_options_in_order() {
        let params = json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "tc-1", "title": "Write notes.txt", "kind": "edit" },
            "options": [
                option("allow", "allow_once"),
                option("always", "allow_always"),
                option("reject", "reject_once"),
                option("never", "reject_always"),
            ]
        });
        let request = parse_permission_request(&params, "perm-1".to_string()).expect("parsed");
        assert_eq!(request.request_id, "perm-1");
        assert_eq!(request.tool_call_id, "tc-1");
        assert_eq!(request.title.as_deref(), Some("Write notes.txt"));
        assert_eq!(request.kind.as_deref(), Some("edit"));
        let kinds: Vec<_> = request.options.iter().map(|o| o.kind).collect();
        assert_eq!(
            kinds,
            [
                PermissionOptionKind::AllowOnce,
                PermissionOptionKind::AllowAlways,
                PermissionOptionKind::RejectOnce,
                PermissionOptionKind::RejectAlways,
            ]
        );
        assert_eq!(request.options.first().map(|o| o.name.as_str()), Some("Name of allow"));
    }

    #[test]
    fn options_are_capped_and_unusable_ones_are_dropped() {
        let mut options: Vec<Value> = vec![
            json!({ "optionId": "", "name": "empty id", "kind": "allow_once" }),
            json!({ "optionId": "odd", "name": "unknown kind", "kind": "allow_forever" }),
            json!({ "name": "no id", "kind": "allow_once" }),
            json!({ "optionId": "x".repeat(MAX_ID_BYTES + 1), "name": "long", "kind": "allow_once" }),
            option("dup", "allow_once"),
            option("dup", "reject_once"),
        ];
        for index in 0..20 {
            options.push(option(&format!("opt-{index}"), "allow_once"));
        }
        let params = json!({ "toolCall": { "toolCallId": "tc" }, "options": options });
        let request = parse_permission_request(&params, "perm-1".to_string()).expect("parsed");
        assert_eq!(request.options.len(), MAX_PERMISSION_OPTIONS);
        assert_eq!(request.options.first().map(|o| o.option_id.as_str()), Some("dup"));
        assert_eq!(
            request.options.first().map(|o| o.kind),
            Some(PermissionOptionKind::AllowOnce),
            "the first option with an id wins"
        );
        assert!(request.title.is_none());
    }

    #[test]
    fn a_request_nobody_could_answer_is_not_a_request() {
        let no_tool_call = json!({ "options": [option("allow", "allow_once")] });
        assert!(parse_permission_request(&no_tool_call, "p".to_string()).is_none());

        let no_options = json!({ "toolCall": { "toolCallId": "tc" }, "options": [] });
        assert!(parse_permission_request(&no_options, "p".to_string()).is_none());

        let only_unknown = json!({
            "toolCall": { "toolCallId": "tc" },
            "options": [option("odd", "something_else")]
        });
        assert!(parse_permission_request(&only_unknown, "p".to_string()).is_none());

        let options_not_a_list = json!({ "toolCall": { "toolCallId": "tc" }, "options": "allow" });
        assert!(parse_permission_request(&options_not_a_list, "p".to_string()).is_none());
    }

    #[test]
    fn agent_text_is_flattened_to_one_bounded_line() {
        let title = format!("Run\n\t`rm`\u{1b}[31m  now {}", "z".repeat(400));
        let params = json!({
            "toolCall": { "toolCallId": "tc", "title": title },
            "options": [json!({
                "optionId": "allow",
                "name": format!("Yes\r\n{}", "y".repeat(200)),
                "kind": "allow_once"
            })]
        });
        let request = parse_permission_request(&params, "p".to_string()).expect("parsed");
        let title = request.title.expect("title");
        assert!(title.starts_with("Run `rm`[31m now zzz"), "got {title:?}");
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
        let name = &request.options.first().expect("option").name;
        assert!(name.starts_with("Yes yyy"), "got {name:?}");
        assert_eq!(name.chars().count(), MAX_OPTION_NAME_CHARS + 1);
    }

    #[test]
    fn decisions_are_written_in_the_protocol_shape() {
        let selected = PermissionDecision::Selected {
            option_id: "allow".to_string(),
        };
        assert_eq!(
            selected.to_rpc_result(),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
        );
        assert_eq!(
            PermissionDecision::Cancelled.to_rpc_result(),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }
}
