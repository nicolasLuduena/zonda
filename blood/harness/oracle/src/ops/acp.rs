//! `zonda-acp`: ACP messages, permissions, session config, and JSON depth bounds.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use zonda_acp::{
    AcpError, AcpLimits, AgentProfile, AgentProfileKind, AttachmentSourceKind,
    DEFAULT_MAX_ACP_JSON_DEPTH, PromptCapabilities, SessionConfigState, detect_mime_type,
    encode_text_attachment, estimate_text_attachment_wire_bytes, validate_json_depth,
};
use zonda_oracle_acp::{
    ConfigUpdateKind, PermissionDecision, SessionConfigState as FrozenSessionConfigState,
    decision_to_rpc_result, parse_config_update, parse_permission_request, parse_session_update,
    update_replaces_config,
};

use super::{Table, answer, bytes, missing, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("acp.session_update", acp_session_update),
    ("acp.permission_request", acp_permission_request),
    ("acp.decision", acp_decision),
    ("acp.session_config", acp_session_config),
    ("acp.config_update", acp_config_update),
    ("acp.json_depth", acp_json_depth),
    ("acp.profile_validate", acp_profile_validate),
    ("acp.mime_type", acp_mime_type),
    ("acp.attachment_estimate_text", acp_attachment_estimate_text),
    ("acp.attachment_encode_text", acp_attachment_encode_text),
];

#[derive(Serialize)]
struct DecisionReply {
    decision: PermissionDecision,
    rpc_result: Value,
}

#[derive(Serialize)]
struct SessionConfigReply {
    after_mode_update: Option<SessionConfigState>,
    effort_id: Option<String>,
    mode_applied: Option<bool>,
    mode_id: Option<String>,
    model_id: Option<String>,
    state: SessionConfigState,
}

#[derive(Serialize)]
struct ParsedConfigUpdateReply {
    kind: &'static str,
    state: FrozenSessionConfigState,
}

#[derive(Serialize)]
struct ConfigUpdateReply {
    parsed: Option<ParsedConfigUpdateReply>,
    replaces: bool,
}

fn acp_session_update(a: &Args) -> Answer {
    ok(parse_session_update(part(a, "update")?))
}

fn acp_permission_request(a: &Args) -> Answer {
    let params = part(a, "params")?;
    let request_id = text(a, "request_id")?.to_string();
    ok(parse_permission_request(params, request_id))
}

fn acp_decision(a: &Args) -> Answer {
    let raw = bytes(a)?;
    let res: Result<DecisionReply, AcpError> = (|| {
        let s = std::str::from_utf8(&raw).map_err(|source| AcpError::InvalidUtf8 { source })?;
        let decision: PermissionDecision =
            serde_json::from_str(s).map_err(|source| AcpError::MalformedJson { source })?;
        let rpc_result = decision_to_rpc_result(&decision);
        Ok(DecisionReply {
            decision,
            rpc_result,
        })
    })();
    answer(res)
}

fn acp_session_config(a: &Args) -> Answer {
    let result = part(a, "result")?;
    let mut state = SessionConfigState::parse_from_session_new(result);
    let model_id = state.model_option().map(|o| o.id.clone());
    let effort_id = state.effort_option().map(|o| o.id.clone());
    let mode_id = state.mode_option().map(|o| o.id.clone());
    let initial = state.clone();
    let (mode_applied, after_mode_update) = match a.get("mode_update").and_then(Value::as_str) {
        Some(mode) => {
            let applied = state.apply_current_mode_update(mode);
            (Some(applied), Some(state))
        }
        None => (None, None),
    };
    ok(SessionConfigReply {
        after_mode_update,
        effort_id,
        mode_applied,
        mode_id,
        model_id,
        state: initial,
    })
}

fn acp_config_update(a: &Args) -> Answer {
    let update = part(a, "update")?;
    let replaces = update_replaces_config(update);
    let parsed = parse_config_update(update).map(|u| match u {
        ConfigUpdateKind::Replace(state) => ParsedConfigUpdateReply {
            kind: "replace",
            state,
        },
        ConfigUpdateKind::Merge(state) => ParsedConfigUpdateReply {
            kind: "merge",
            state,
        },
    });
    ok(ConfigUpdateReply { parsed, replaces })
}

fn acp_json_depth(a: &Args) -> Answer {
    let raw = bytes(a)?;
    let max_depth = match a.get("max_depth") {
        Some(v) => v.as_u64().ok_or_else(|| missing("max_depth"))? as usize,
        None => DEFAULT_MAX_ACP_JSON_DEPTH,
    };
    answer(validate_json_depth(&raw, max_depth))
}

fn acp_profile_validate(a: &Args) -> Answer {
    let kind_text = text(a, "kind")?;
    let kind: AgentProfileKind = match kind_text.parse() {
        Ok(kind) => kind,
        Err(err) => return answer::<(), AcpError>(Err(err)),
    };
    let program = text(a, "program")?;
    let args = match a.get("args") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| missing("args"))
            })
            .collect::<Result<Vec<String>, Fail>>()?,
        Some(_) => return Err(missing("args")),
    };
    let env = match a.get("env") {
        None => BTreeMap::new(),
        Some(Value::Object(map)) => {
            let mut env = BTreeMap::new();
            for (key, value) in map {
                let value = value.as_str().ok_or_else(|| missing("env"))?;
                env.insert(key.clone(), value.to_string());
            }
            env
        }
        Some(_) => return Err(missing("env")),
    };
    let mut limits = AcpLimits::default();
    match a.get("limits") {
        None => {}
        Some(Value::Object(map)) => {
            if let Some(v) = map.get("max_message_bytes") {
                limits.max_message_bytes = v.as_u64().ok_or_else(|| missing("limits"))? as usize;
            }
            if let Some(v) = map.get("max_outbound_prompt_bytes") {
                limits.max_outbound_prompt_bytes =
                    v.as_u64().ok_or_else(|| missing("limits"))? as usize;
            }
            if let Some(v) = map.get("max_json_depth") {
                limits.max_json_depth = v.as_u64().ok_or_else(|| missing("limits"))? as usize;
            }
            if let Some(v) = map.get("shutdown_grace_ms") {
                limits.shutdown_grace_ms = v.as_u64().ok_or_else(|| missing("limits"))?;
            }
        }
        Some(_) => return Err(missing("limits")),
    }
    let profile = AgentProfile {
        kind,
        program: program.into(),
        args,
        env,
        limits,
    };
    answer(profile.validate())
}

fn acp_mime_type(a: &Args) -> Answer {
    ok(detect_mime_type(Path::new(text(a, "path")?)))
}

fn caps_field(v: &Value, key: &str) -> Result<bool, Fail> {
    v.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| missing(key))
}

fn caps_arg(a: &Args) -> Result<PromptCapabilities, Fail> {
    let caps = part(a, "caps")?;
    Ok(PromptCapabilities {
        image: caps_field(caps, "image")?,
        audio: caps_field(caps, "audio")?,
        embedded_context: caps_field(caps, "embedded_context")?,
    })
}

fn opt_text(a: &Args, key: &str) -> Result<Option<String>, Fail> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(missing(key)),
    }
}

fn acp_attachment_estimate_text(a: &Args) -> Answer {
    let name = text(a, "name")?;
    let uri = text(a, "uri")?;
    let mime_type = text(a, "mime_type")?;
    let text_bytes = a
        .get("text_bytes")
        .and_then(Value::as_u64)
        .ok_or_else(|| missing("text_bytes"))? as usize;
    let caps = caps_arg(a)?;
    answer(estimate_text_attachment_wire_bytes(
        name, uri, mime_type, text_bytes, &caps,
    ))
}

fn acp_attachment_encode_text(a: &Args) -> Answer {
    let name = text(a, "name")?;
    let uri = text(a, "uri")?;
    let mime_type = text(a, "mime_type")?;
    let text_value = text(a, "text")?;
    let source_kind = match text(a, "source_kind")? {
        "local_file" => AttachmentSourceKind::LocalFile,
        "project_smart_media" => AttachmentSourceKind::ProjectSmartMedia,
        "project_copy_doc" => AttachmentSourceKind::ProjectCopyDoc,
        _ => return Err(missing("source_kind")),
    };
    let caps = caps_arg(a)?;
    let doc_id = opt_text(a, "doc_id")?;
    let display_path = opt_text(a, "display_path")?;
    match encode_text_attachment(
        name,
        uri,
        mime_type,
        text_value,
        source_kind,
        &caps,
        doc_id,
        display_path,
    ) {
        Ok((block, record)) => ok(json!({
            "block": block.to_acp_json(),
            "record": json!(record),
        })),
        Err(err) => answer::<Value, AcpError>(Err(err)),
    }
}
