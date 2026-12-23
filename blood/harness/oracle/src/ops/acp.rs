//! `zonda-acp`: ACP messages, permissions, session config, and JSON depth bounds.

use serde::Serialize;
use serde_json::Value;
use zonda_acp::{AcpError, DEFAULT_MAX_ACP_JSON_DEPTH, SessionConfigState, validate_json_depth};
use zonda_oracle_acp::{
    ConfigUpdateKind, PermissionDecision, SessionConfigState as FrozenSessionConfigState,
    decision_to_rpc_result, parse_config_update, parse_permission_request, parse_session_update,
    update_replaces_config,
};

use super::{Table, answer, bytes, missing, ok, part, text};
use crate::{Answer, Args};

pub const OPS: Table = &[
    ("acp.session_update", acp_session_update),
    ("acp.permission_request", acp_permission_request),
    ("acp.decision", acp_decision),
    ("acp.session_config", acp_session_config),
    ("acp.config_update", acp_config_update),
    ("acp.json_depth", acp_json_depth),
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
