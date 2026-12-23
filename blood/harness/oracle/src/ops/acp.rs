//! `zonda-acp`: ACP messages, permissions, session config, and JSON depth bounds.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use zonda_acp::{
    AcpError, AcpLimits, ActiveWorkspaceContext, AgentProfile, AgentProfileKind,
    AttachmentSourceKind, ContextSkillSource, DEFAULT_MAX_ACP_JSON_DEPTH, InjectedSkillInput,
    MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, MCP_TOOL_RENDER_FRAME, McpServerConfig, McpTransport,
    PromptCapabilities, RenderedSessionContext, SessionConfigState, SessionContextInput,
    SessionContextLimits, ZONDA_MCP_SERVER_NAME, ZONDA_MCP_TOOL_NAMES,
    build_zonda_mcp_server_config, detect_mime_type, encode_text_attachment,
    estimate_text_attachment_wire_bytes, validate_bcp47_locale, validate_json_depth,
    validate_mcp_server_config, zonda_mcp_tool_descriptors,
};
use zonda_doc::Project;
use zonda_plugin::PluginRegistry;
use zonda_oracle_acp::{
    ConfigUpdateKind, PROJECT_LOCALE_EXT_NAMESPACE, PermissionDecision,
    SessionConfigState as FrozenSessionConfigState, assemble_project_session_context_with_workspace,
    decision_to_rpc_result, error::DaemonError, parse_config_update, parse_permission_request,
    parse_session_update, resolve_project_locale, update_replaces_config,
};

use super::{Table, answer, bad, bytes, missing, ok, part, text};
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
    ("acp.context", acp_context),
    ("acp.locale", acp_locale),
    ("acp.limits", acp_limits),
    ("acp.project_context", acp_project_context),
    ("acp.project_locale", acp_project_locale),
    ("acp.mcp_config", acp_mcp_config),
    ("acp.mcp_validate", acp_mcp_validate),
    ("acp.host_names", acp_host_names),
    ("acp.render_frame_schema", acp_render_frame_schema),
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

fn req_str(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, Fail> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| missing(key))
}

fn opt_str_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| missing(key)),
    }
}

fn opt_u64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<usize>, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| missing(key)),
    }
}

fn opt_i64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<Option<i64>, Fail> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| missing(key)),
    }
}

fn parse_limits(a: &Args) -> Result<SessionContextLimits, Fail> {
    let mut limits = SessionContextLimits::default();
    let Some(value) = a.get("limits") else {
        return Ok(limits);
    };
    if value.is_null() {
        return Ok(limits);
    }
    let obj = value.as_object().ok_or_else(|| missing("limits"))?;
    if let Some(v) = obj.get("max_total_bytes") {
        limits.max_total_bytes = v.as_u64().ok_or_else(|| missing("max_total_bytes"))? as usize;
    }
    if let Some(v) = obj.get("max_skills") {
        limits.max_skills = v.as_u64().ok_or_else(|| missing("max_skills"))? as usize;
    }
    if let Some(v) = obj.get("max_skill_body_bytes") {
        limits.max_skill_body_bytes = v
            .as_u64()
            .ok_or_else(|| missing("max_skill_body_bytes"))?
            as usize;
    }
    if let Some(v) = obj.get("max_brand_voice_bytes") {
        limits.max_brand_voice_bytes = v
            .as_u64()
            .ok_or_else(|| missing("max_brand_voice_bytes"))?
            as usize;
    }
    if let Some(v) = obj.get("max_brand_tokens") {
        limits.max_brand_tokens = v.as_u64().ok_or_else(|| missing("max_brand_tokens"))? as usize;
    }
    if let Some(v) = obj.get("max_token_value_bytes") {
        limits.max_token_value_bytes = v
            .as_u64()
            .ok_or_else(|| missing("max_token_value_bytes"))?
            as usize;
    }
    Ok(limits)
}

fn parse_workspace(a: &Args) -> Result<Option<ActiveWorkspaceContext>, Fail> {
    let Some(value) = a.get("workspace_context") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or_else(|| missing("workspace_context"))?;
    Ok(Some(ActiveWorkspaceContext {
        active_deliverable_id: opt_str_field(obj, "active_deliverable_id")?,
        active_composition_id: opt_str_field(obj, "active_composition_id")?,
        active_page_id: opt_str_field(obj, "active_page_id")?,
        active_page_index: opt_u64_field(obj, "active_page_index")?,
        selected_layer_id: opt_str_field(obj, "selected_layer_id")?,
        selected_track_id: opt_str_field(obj, "selected_track_id")?,
        selected_clip_id: opt_str_field(obj, "selected_clip_id")?,
        playhead_ticks: opt_i64_field(obj, "playhead_ticks")?,
        selected_range_start_ticks: opt_i64_field(obj, "selected_range_start_ticks")?,
        selected_range_end_ticks: opt_i64_field(obj, "selected_range_end_ticks")?,
        ..ActiveWorkspaceContext::default()
    }))
}

fn parse_skill_source(v: &Value) -> Result<ContextSkillSource, Fail> {
    match v.as_str() {
        Some("builtin") => Ok(ContextSkillSource::Builtin),
        Some("global") => Ok(ContextSkillSource::Global),
        Some("project") => Ok(ContextSkillSource::Project),
        _ => Err(missing("source")),
    }
}

fn parse_skills(a: &Args) -> Result<Vec<InjectedSkillInput>, Fail> {
    let Some(value) = a.get("skills") else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let list = value.as_array().ok_or_else(|| missing("skills"))?;
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let obj = item.as_object().ok_or_else(|| missing("skills"))?;
        let source_val = obj.get("source").ok_or_else(|| missing("source"))?;
        out.push(InjectedSkillInput {
            id: req_str(obj, "id")?,
            name: req_str(obj, "name")?,
            source: parse_skill_source(source_val)?,
            locale: req_str(obj, "locale")?,
            description: opt_str_field(obj, "description")?,
            body: req_str(obj, "body")?,
        });
    }
    Ok(out)
}

fn parse_context_input(a: &Args) -> Result<SessionContextInput, Fail> {
    Ok(SessionContextInput {
        project_title: text(a, "project_title")?.to_string(),
        locale: text(a, "locale")?.to_string(),
        brand_kit: None,
        workspace_context: parse_workspace(a)?,
        skills: parse_skills(a)?,
    })
}

fn acp_context(a: &Args) -> Answer {
    let input = match parse_context_input(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let limits = match parse_limits(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    answer(RenderedSessionContext::assemble(input, limits))
}

fn acp_locale(a: &Args) -> Answer {
    let locale = match text(a, "locale") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    answer(validate_bcp47_locale(locale))
}

fn acp_limits(a: &Args) -> Answer {
    let limits = match parse_limits(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    answer(limits.validate())
}

fn acp_project_context(a: &Args) -> Answer {
    let project_text = match text(a, "project") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let limits = match parse_limits(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let workspace = match parse_workspace(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let locale_override = a.get("locale").and_then(Value::as_str).map(str::to_string);
    let include_starter_skills = a
        .get("starter_skills")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let res: Result<RenderedSessionContext, DaemonError> = (|| {
        let mut project = Project::from_json_str(project_text)?;
        if let Some(tag) = locale_override {
            project
                .ext
                .insert(PROJECT_LOCALE_EXT_NAMESPACE.to_string(), Value::String(tag));
        }
        if include_starter_skills {
            let registry = PluginRegistry::discover(None, None)?;
            return assemble_project_session_context_with_workspace(
                &project,
                &registry,
                limits,
                workspace.as_ref(),
            );
        }
        // Frozen Rust starter skills predate F3's rewritten `zonda.data` skills and mention
        // dropped Brand Kit tools; parity cases compare the bridge without skills.
        let locale = resolve_project_locale(&project);
        let input = SessionContextInput {
            project_title: project.title.clone(),
            locale,
            brand_kit: None,
            workspace_context: workspace.clone(),
            skills: Vec::new(),
        };
        Ok(RenderedSessionContext::assemble(input, limits)?)
    })();
    answer(res)
}

fn acp_project_locale(a: &Args) -> Answer {
    let project_text = match text(a, "project") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let locale_override = a.get("locale").and_then(Value::as_str).map(str::to_string);
    let res: Result<String, DaemonError> = (|| {
        let mut project = Project::from_json_str(project_text)?;
        if let Some(tag) = locale_override {
            project
                .ext
                .insert(PROJECT_LOCALE_EXT_NAMESPACE.to_string(), Value::String(tag));
        }
        Ok(resolve_project_locale(&project))
    })();
    answer(res)
}

fn acp_mcp_config(a: &Args) -> Answer {
    let url = match text(a, "url") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let token = match text(a, "bearer_token") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    answer(build_zonda_mcp_server_config(url, token))
}

fn parse_mcp_headers(obj: &serde_json::Map<String, Value>) -> Result<BTreeMap<String, String>, Fail> {
    let mut headers = BTreeMap::new();
    let Some(value) = obj.get("headers") else {
        return Ok(headers);
    };
    if value.is_null() {
        return Ok(headers);
    }
    let list = value.as_array().ok_or_else(|| missing("headers"))?;
    for item in list {
        let entry = item.as_object().ok_or_else(|| missing("headers"))?;
        let name = req_str(entry, "name")?;
        let value = req_str(entry, "value")?;
        headers.insert(name, value);
    }
    Ok(headers)
}

fn parse_mcp_env(obj: &serde_json::Map<String, Value>) -> Result<BTreeMap<String, String>, Fail> {
    let mut env = BTreeMap::new();
    let Some(value) = obj.get("env") else {
        return Ok(env);
    };
    if value.is_null() {
        return Ok(env);
    }
    let map = value.as_object().ok_or_else(|| missing("env"))?;
    for (k, v) in map {
        let s = v.as_str().ok_or_else(|| missing("env"))?;
        env.insert(k.clone(), s.to_string());
    }
    Ok(env)
}

fn parse_mcp_config(a: &Args) -> Result<McpServerConfig, Fail> {
    let name = text(a, "name")?.to_string();
    let transport_val = part(a, "transport")?;
    let obj = transport_val
        .as_object()
        .ok_or_else(|| missing("transport"))?;
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("type"))?;
    let transport = match kind {
        "http" => McpTransport::Http {
            url: req_str(obj, "url")?,
            headers: parse_mcp_headers(obj)?,
        },
        "stdio" => {
            let command = req_str(obj, "command")?;
            let mut args = Vec::new();
            if let Some(v) = obj.get("args") {
                if !v.is_null() {
                    let list = v.as_array().ok_or_else(|| missing("args"))?;
                    for item in list {
                        args.push(item.as_str().ok_or_else(|| missing("args"))?.to_string());
                    }
                }
            }
            McpTransport::Stdio {
                command,
                args,
                env: parse_mcp_env(obj)?,
            }
        }
        _ => return Err(missing("type")),
    };
    Ok(McpServerConfig { name, transport })
}

fn acp_mcp_validate(a: &Args) -> Answer {
    let cfg = match parse_mcp_config(a) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let res = validate_mcp_server_config(&cfg);
    match res {
        Ok(()) => ok(Value::Null),
        Err(e) => answer::<(), AcpError>(Err(e)),
    }
}

fn acp_host_names(_a: &Args) -> Answer {
    // The four tools dropped by issue #214 are omitted from the ported 40-tool constant.
    const DROPPED: [&str; 4] = [
        "apply_brand_kit",
        "create_brand_kit",
        "instantiate_copy_template",
        "evaluate_copy_guide",
    ];
    let kept: Vec<&str> = ZONDA_MCP_TOOL_NAMES
        .iter()
        .copied()
        .filter(|name| !DROPPED.contains(name))
        .collect();
    ok(json!({
        "server_name": ZONDA_MCP_SERVER_NAME,
        "tool_names": kept,
    }))
}

fn acp_render_frame_schema(a: &Args) -> Answer {
    let which = match text(a, "which") {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let want = match which {
        "render_frame" => MCP_TOOL_RENDER_FRAME,
        "inspect_layout_diagnostics" => MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
        _ => return bad(format!("unknown schema `{which}`")),
    };
    let descriptors = zonda_mcp_tool_descriptors();
    let desc = descriptors
        .into_iter()
        .find(|d| d.name == want)
        .ok_or_else(|| missing("which"))?;
    ok(desc.input_schema)
}
