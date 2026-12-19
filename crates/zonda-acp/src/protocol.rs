use serde::{Deserialize, Serialize};
use serde_json::Value;

/// ACP protocol version negotiated during `initialize`.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

/// Prompt content capabilities advertised by an ACP agent during `initialize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCapabilities {
    #[serde(default)]
    pub image: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub embedded_context: bool,
}

/// Negotiated metadata returned by the external ACP agent on `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitializeResult {
    pub protocol_version: u32,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub agent_version: Option<String>,
    #[serde(default)]
    pub supports_mcp_http: bool,
    #[serde(default)]
    pub prompt_capabilities: PromptCapabilities,
}

/// Lifecycle state of an agent tool-call step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

/// Terminal reason reported by an ACP agent when `session/prompt` completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    Refusal,
    Error,
}

/// Persisted lifecycle state of a chat turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

/// Initial structured tool-call step emitted by an ACP agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallStep {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub status: ToolCallStatus,
    #[serde(default)]
    pub raw_input: Option<Value>,
}

/// Incremental update to a previously reported tool-call step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallUpdate {
    pub tool_call_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<ToolCallStatus>,
    #[serde(default)]
    pub raw_output: Option<Value>,
}

/// Ordered event emitted during an ACP prompt turn and forwarded over `zondad`'s WebSocket stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentEvent {
    MessageChunk { text: String },
    ThoughtChunk { text: String },
    ToolCall(ToolCallStep),
    ToolCallUpdate(ToolCallUpdate),
    ConfigOptionsUpdated { config: crate::session_config::SessionConfigState },
    CurrentModeUpdated { mode_id: String },
    TurnCompleted { stop_reason: StopReason },
    TurnFailed { error: String },
}

/// Parses an ACP `session/update` notification `params.update` JSON object into a typed [`AgentEvent`].
/// Returns `Ok(None)` for valid but unrecognized/informational update variants so future ACP
/// extensions do not break streaming.
pub(crate) fn parse_session_update(update: &Value) -> Option<AgentEvent> {
    let obj = update.as_object()?;
    let kind = obj.get("sessionUpdate").and_then(Value::as_str)?;

    match kind {
        "agent_message_chunk" => {
            let text = extract_text_content(obj.get("content"))?;
            Some(AgentEvent::MessageChunk { text })
        }
        "agent_thought_chunk" => {
            let text = extract_text_content(obj.get("content"))?;
            Some(AgentEvent::ThoughtChunk { text })
        }
        "tool_call" => {
            let tool_call_id = obj.get("toolCallId").and_then(Value::as_str)?.to_string();
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Tool call")
                .to_string();
            let step_kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = obj
                .get("status")
                .and_then(Value::as_str)
                .and_then(parse_tool_call_status)
                .unwrap_or(ToolCallStatus::Pending);
            let raw_input = obj.get("rawInput").cloned();
            Some(AgentEvent::ToolCall(ToolCallStep {
                tool_call_id,
                title,
                kind: step_kind,
                status,
                raw_input,
            }))
        }
        "tool_call_update" => {
            let tool_call_id = obj.get("toolCallId").and_then(Value::as_str)?.to_string();
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = obj
                .get("status")
                .and_then(Value::as_str)
                .and_then(parse_tool_call_status);
            let raw_output = obj.get("rawOutput").cloned();
            Some(AgentEvent::ToolCallUpdate(ToolCallUpdate {
                tool_call_id,
                title,
                status,
                raw_output,
            }))
        }
        "config_option_update" => {
            // Ignore malformed updates (including a present-but-non-array `configOptions`
            // key, even alongside legacy maps) instead of wiping cached state. An explicit
            // empty `configOptions: []` array is still a valid clear.
            let config = match crate::session_config::SessionConfigState::parse_update(update)? {
                crate::session_config::ParsedConfigUpdate::Replace(config)
                | crate::session_config::ParsedConfigUpdate::Merge(config) => config,
            };
            Some(AgentEvent::ConfigOptionsUpdated { config })
        }
        "current_mode_update" => {
            let mode_id = obj
                .get("currentModeId")
                .or_else(|| obj.get("modeId"))
                .and_then(Value::as_str)
                .filter(|mode_id| {
                    !mode_id.is_empty()
                        && mode_id.len() <= crate::bounds::MAX_CONFIG_ID_BYTES
                        && crate::session_config::safe_identifier(
                            mode_id,
                            crate::bounds::MAX_CONFIG_ID_BYTES,
                        )
                        .is_some()
                })?
                .to_string();
            Some(AgentEvent::CurrentModeUpdated { mode_id })
        }
        _ => None,
    }
}

pub(crate) fn parse_stop_reason(raw: Option<&str>) -> StopReason {
    match raw {
        Some("end_turn") | None => StopReason::EndTurn,
        Some("cancelled") => StopReason::Cancelled,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("refusal") => StopReason::Refusal,
        Some(_) => StopReason::Error,
    }
}

fn parse_tool_call_status(raw: &str) -> Option<ToolCallStatus> {
    match raw {
        "pending" => Some(ToolCallStatus::Pending),
        "in_progress" => Some(ToolCallStatus::InProgress),
        "completed" => Some(ToolCallStatus::Completed),
        "failed" => Some(ToolCallStatus::Failed),
        "cancelled" => Some(ToolCallStatus::Cancelled),
        _ => None,
    }
}

fn extract_text_content(content: Option<&Value>) -> Option<String> {
    let val = content?;
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    let obj = val.as_object()?;
    if obj.get("type").and_then(Value::as_str) == Some("text") {
        return obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
    }
    obj.get("text")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_standard_acp_session_updates() {
        let msg = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Hello" }
        });
        assert_eq!(
            parse_session_update(&msg),
            Some(AgentEvent::MessageChunk {
                text: "Hello".to_string()
            })
        );

        let tc = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-1",
            "title": "Inspect project",
            "kind": "read",
            "status": "in_progress",
            "rawInput": { "k": 1 }
        });
        assert!(matches!(
            parse_session_update(&tc),
            Some(AgentEvent::ToolCall(ToolCallStep {
                status: ToolCallStatus::InProgress,
                ..
            }))
        ));

        let tcu = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "status": "completed",
            "rawOutput": { "ok": true }
        });
        assert!(matches!(
            parse_session_update(&tcu),
            Some(AgentEvent::ToolCallUpdate(ToolCallUpdate {
                status: Some(ToolCallStatus::Completed),
                ..
            }))
        ));

        let mode = json!({
            "sessionUpdate": "current_mode_update",
            "currentModeId": "plan"
        });
        assert_eq!(
            parse_session_update(&mode),
            Some(AgentEvent::CurrentModeUpdated {
                mode_id: "plan".to_string()
            })
        );

        let config = json!({
            "sessionUpdate": "config_option_update",
            "configOptions": []
        });
        assert!(matches!(
            parse_session_update(&config),
            Some(AgentEvent::ConfigOptionsUpdated { .. })
        ));

        let malformed_config = json!({
            "sessionUpdate": "config_option_update",
            "configOptions": "not-an-array"
        });
        assert!(parse_session_update(&malformed_config).is_none());

        let malformed_with_legacy = json!({
            "sessionUpdate": "config_option_update",
            "configOptions": { "bad": true },
            "models": {
                "currentModelId": "opus-4",
                "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
            }
        });
        assert!(parse_session_update(&malformed_with_legacy).is_none());

        let partial_legacy = json!({
            "sessionUpdate": "config_option_update",
            "models": {
                "currentModelId": "opus-4",
                "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
            }
        });
        assert!(matches!(
            parse_session_update(&partial_legacy),
            Some(AgentEvent::ConfigOptionsUpdated { config })
                if config.model_option().is_some() && config.mode_option().is_none()
        ));
    }

    #[test]
    fn agent_event_all_variants_serde_roundtrip_without_tag_collision() {
        let events = [
            AgentEvent::MessageChunk {
                text: "chunk".to_string(),
            },
            AgentEvent::ThoughtChunk {
                text: "thought".to_string(),
            },
            AgentEvent::ToolCall(ToolCallStep {
                tool_call_id: "tc-1".to_string(),
                title: "Inspect project".to_string(),
                kind: Some("read".to_string()),
                status: ToolCallStatus::InProgress,
                raw_input: Some(json!({ "turn": 1 })),
            }),
            AgentEvent::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: "tc-1".to_string(),
                title: Some("Inspect project".to_string()),
                status: Some(ToolCallStatus::Completed),
                raw_output: Some(json!({ "ok": true })),
            }),
            AgentEvent::TurnCompleted {
                stop_reason: StopReason::EndTurn,
            },
            AgentEvent::TurnFailed {
                error: "boom".to_string(),
            },
        ];

        for ev in events {
            let encoded = serde_json::to_string(&ev).expect("serialize AgentEvent");
            let decoded: AgentEvent =
                serde_json::from_str(&encoded).expect("deserialize AgentEvent");
            assert_eq!(decoded, ev);
        }
    }
}
