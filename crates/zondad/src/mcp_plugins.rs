//! MCP plugin, styling, effects, and copy-helper tool implementations (Issue #114 Wave 1).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};
use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    DocError, ShaderParamValue, validate_copy_doc_content, validate_copy_doc_path,
    validate_identifier, validate_no_traversal,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyClipTransitionOptions, ApplyShaderFilterOptions,
    CopyTemplateInstantiateOptions, PluginError, ShaderFilterTarget,
};

use crate::error::DaemonError;
use crate::protocol::{EvaluateCopyGuideResponse, PluginsResponse, TxResponse};
use crate::server::AppState;
use crate::tx_commit::{commit_with_turn_context, tx_response};

fn to_json_value<T: Serialize>(value: &T) -> Result<Value, DaemonError> {
    serde_json::to_value(value).map_err(|source| DaemonError::MalformedJson { source })
}

fn normalize_optional_project_dir(
    project_dir: Option<&Path>,
) -> Result<Option<PathBuf>, DaemonError> {
    let Some(path) = project_dir else {
        return Ok(None);
    };
    validate_no_traversal(path)?;
    let canonical = fs::canonicalize(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: canonical,
        }));
    }
    Ok(Some(canonical))
}

fn plugins_payload_for_kind(
    response: PluginsResponse,
    kind: Option<&str>,
) -> Result<Value, DaemonError> {
    match kind {
        None | Some("all") => to_json_value(&response),
        Some("brand_kits") => Ok(json!({
            "kind": "brand_kits",
            "brand_kits": response.brand_kits,
        })),
        Some("platform_presets") => Ok(json!({
            "kind": "platform_presets",
            "platform_presets": response.platform_presets,
        })),
        Some("caption_styles") => Ok(json!({
            "kind": "caption_styles",
            "caption_styles": response.caption_styles,
        })),
        Some("shaders") => Ok(json!({
            "kind": "shaders",
            "shader_effects": response.shader_effects,
        })),
        Some("social_copy") => Ok(json!({
            "kind": "social_copy",
            "copy_guides": response.copy_guides,
            "copy_templates": response.copy_templates,
        })),
        Some("media_tools") => Ok(json!({
            "kind": "media_tools",
            "media_tools": response.media_tools,
        })),
        Some("skills") => Ok(json!({
            "kind": "skills",
            "skills": response.skills,
            "warnings": response.warnings,
        })),
        Some(_) => Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "kind",
            reason: "unknown list_plugins kind; expected all, brand_kits, platform_presets, caption_styles, shaders, social_copy, media_tools, or skills",
        })),
    }
}

async fn resolve_plugin_config_dir(
    state: &AppState,
    canonical_project: Option<&Path>,
    config_override: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    match config_override {
        Some(raw) => state.resolve_effective_config_dir(Some(raw)),
        None => match canonical_project {
            Some(dir) => state.resolve_project_plugin_config_dir(dir).await,
            None => state.resolve_effective_config_dir(None),
        },
    }
}

/// Loads or reloads the plugin registry for a Project and returns the public plugin view.
pub(crate) async fn load_plugins_response(
    state: &AppState,
    project_dir: Option<&Path>,
    config_override: Option<&str>,
    reload: bool,
) -> Result<PluginsResponse, DaemonError> {
    let canonical_project = normalize_optional_project_dir(project_dir)?;
    let cfg_dir =
        resolve_plugin_config_dir(state, canonical_project.as_deref(), config_override).await?;
    let mut registry = if reload {
        state
            .reload_plugins(&cfg_dir, canonical_project.as_deref())
            .await?
    } else {
        state
            .get_or_load_plugins(&cfg_dir, canonical_project.as_deref())
            .await?
    };
    state
        .refresh_project_skill_state(&mut registry, canonical_project.as_deref())
        .await;
    Ok(PluginsResponse::from(&registry))
}

/// Lists loaded declarative plugins, presets, skills (with effective enabled state), and warnings.
pub(crate) async fn list_plugins_tool(
    state: &AppState,
    project_dir: Option<&Path>,
    kind: Option<&str>,
) -> Result<Value, DaemonError> {
    let response = load_plugins_response(state, project_dir, None, false).await?;
    plugins_payload_for_kind(response, kind)
}

/// Applies a declarative Brand Kit as a validated, undoable transaction.
pub(crate) async fn apply_brand_kit_response(
    state: &AppState,
    project_dir: &Path,
    brand_kit_id: &str,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let tx = registry.build_apply_brand_kit_transaction(brand_kit_id, session.engine.project())?;
    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Applies a declarative Brand Kit for MCP callers.
pub(crate) async fn apply_brand_kit_tool(
    state: &AppState,
    canonical_dir: &Path,
    brand_kit_id: &str,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response =
        apply_brand_kit_response(state, canonical_dir, brand_kit_id, turn_context, None).await?;
    to_json_value(&response)
}

/// Applies a platform preset (aspect ratio, dimensions, safe zones) to a composition.
pub(crate) async fn apply_platform_preset_response(
    state: &AppState,
    project_dir: &Path,
    composition_id: &str,
    preset_id: &str,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;
    let tx = registry.build_apply_platform_preset_transaction(preset_id, composition_id)?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Applies a platform preset for MCP callers.
pub(crate) async fn apply_platform_preset_tool(
    state: &AppState,
    canonical_dir: &Path,
    composition_id: &str,
    preset_id: &str,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = apply_platform_preset_response(
        state,
        canonical_dir,
        composition_id,
        preset_id,
        turn_context,
        None,
    )
    .await?;
    to_json_value(&response)
}

/// Applies an animated caption style preset to a caption track or explicit caption clips.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_caption_style_response(
    state: &AppState,
    project_dir: &Path,
    composition_id: &str,
    track_id: &str,
    preset_id: &str,
    clip_ids: Option<&[String]>,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyCaptionStyleOptions {
        composition_id: composition_id.to_string(),
        track_id: track_id.to_string(),
        clip_ids: clip_ids.map(|ids| ids.to_vec()),
    };
    let tx = registry.build_apply_caption_style_transaction(
        preset_id,
        session.engine.project(),
        &options,
    )?;
    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Applies an animated caption style preset for MCP callers.
pub(crate) async fn apply_caption_style_tool(
    state: &AppState,
    canonical_dir: &Path,
    composition_id: &str,
    track_id: &str,
    preset_id: &str,
    clip_ids: Option<&[String]>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = apply_caption_style_response(
        state,
        canonical_dir,
        composition_id,
        track_id,
        preset_id,
        clip_ids,
        turn_context,
        None,
    )
    .await?;
    to_json_value(&response)
}

/// Applies a runtime WGSL filter shader to a static Page layer or timed Track clip.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_shader_filter_response(
    state: &AppState,
    project_dir: &Path,
    shader_id: &str,
    target: ShaderFilterTarget,
    binding_id: Option<&str>,
    params: BTreeMap<String, ShaderParamValue>,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyShaderFilterOptions {
        target,
        binding_id: binding_id.map(ToOwned::to_owned),
        params,
    };
    let tx = registry.build_apply_shader_filter_transaction(
        shader_id,
        session.engine.project(),
        &options,
    )?;
    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Applies a runtime WGSL filter shader for MCP callers.
pub(crate) async fn apply_shader_filter_tool(
    state: &AppState,
    canonical_dir: &Path,
    shader_id: &str,
    target: ShaderFilterTarget,
    binding_id: Option<&str>,
    params: BTreeMap<String, ShaderParamValue>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = apply_shader_filter_response(
        state,
        canonical_dir,
        shader_id,
        target,
        binding_id,
        params,
        turn_context,
        None,
    )
    .await?;
    to_json_value(&response)
}

/// Applies a runtime WGSL clip-to-clip transition shader between two timed clips.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_clip_transition_response(
    state: &AppState,
    project_dir: &Path,
    shader_id: &str,
    composition_id: &str,
    from_track_id: &str,
    from_clip_id: &str,
    to_track_id: &str,
    to_clip_id: &str,
    transition_id: Option<&str>,
    params: BTreeMap<String, ShaderParamValue>,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = ApplyClipTransitionOptions {
        composition_id: composition_id.to_string(),
        from_track_id: from_track_id.to_string(),
        from_clip_id: from_clip_id.to_string(),
        to_track_id: to_track_id.to_string(),
        to_clip_id: to_clip_id.to_string(),
        transition_id: transition_id.map(ToOwned::to_owned),
        params,
    };
    let tx = registry.build_apply_clip_transition_transaction(
        shader_id,
        session.engine.project(),
        &options,
    )?;
    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Applies a runtime WGSL clip-to-clip transition for MCP callers.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_clip_transition_tool(
    state: &AppState,
    canonical_dir: &Path,
    shader_id: &str,
    composition_id: &str,
    from_track_id: &str,
    from_clip_id: &str,
    to_track_id: &str,
    to_clip_id: &str,
    transition_id: Option<&str>,
    params: BTreeMap<String, ShaderParamValue>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = apply_clip_transition_response(
        state,
        canonical_dir,
        shader_id,
        composition_id,
        from_track_id,
        from_clip_id,
        to_track_id,
        to_clip_id,
        transition_id,
        params,
        turn_context,
        None,
    )
    .await?;
    to_json_value(&response)
}

/// Instantiates a Social Copy starter template as a Copy Doc attached to a Deliverable.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn instantiate_copy_template_response(
    state: &AppState,
    project_dir: &Path,
    deliverable_id: &str,
    template_id: &str,
    copy_doc_id: Option<&str>,
    title: Option<&str>,
    path: Option<&str>,
    language: Option<&str>,
    overwrite_existing: Option<bool>,
    turn_context: Option<&TurnSnapshotContext>,
    config_override: Option<&str>,
) -> Result<TxResponse, DaemonError> {
    let (canonical_dir, session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;

    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let options = CopyTemplateInstantiateOptions {
        deliverable_id: deliverable_id.to_string(),
        copy_doc_id: copy_doc_id.map(ToOwned::to_owned),
        title: title.map(ToOwned::to_owned),
        path: path.map(ToOwned::to_owned),
        language: language.map(ToOwned::to_owned),
        overwrite_existing: overwrite_existing.unwrap_or(true),
        occupied_paths: session.engine.copy_docs().keys().cloned().collect(),
    };
    let tx = registry.build_instantiate_copy_template_transaction(
        template_id,
        session.engine.project(),
        &options,
    )?;
    let diff =
        commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await?;
    drop(session);

    Ok(tx_response(&canonical_dir, diff))
}

/// Instantiates a Social Copy starter template for MCP callers.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn instantiate_copy_template_tool(
    state: &AppState,
    canonical_dir: &Path,
    deliverable_id: &str,
    template_id: &str,
    copy_doc_id: Option<&str>,
    title: Option<&str>,
    path: Option<&str>,
    language: Option<&str>,
    overwrite_existing: Option<bool>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = instantiate_copy_template_response(
        state,
        canonical_dir,
        deliverable_id,
        template_id,
        copy_doc_id,
        title,
        path,
        language,
        overwrite_existing,
        turn_context,
        None,
    )
    .await?;
    to_json_value(&response)
}

/// Evaluates Copy Doc content against one or all active Social Copy guides.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn evaluate_copy_guide_response(
    state: &AppState,
    project_dir: Option<&Path>,
    deliverable_id: Option<&str>,
    copy_doc_id: Option<&str>,
    copy_doc_path: Option<&str>,
    content: Option<&str>,
    platform_id: Option<&str>,
    config_override: Option<&str>,
) -> Result<EvaluateCopyGuideResponse, DaemonError> {
    let has_content = content.is_some();
    let has_path = copy_doc_path.is_some();
    let has_deliverable = deliverable_id.is_some();
    let has_copy_doc_id = copy_doc_id.is_some();

    if has_deliverable != has_copy_doc_id {
        return Err(DaemonError::InvalidCopyGuideRequest {
            reason: "deliverable_id and copy_doc_id must be provided together",
        });
    }
    let has_doc_ref = has_deliverable && has_copy_doc_id;
    let source_count = usize::from(has_content) + usize::from(has_path) + usize::from(has_doc_ref);
    if source_count != 1 {
        return Err(DaemonError::InvalidCopyGuideRequest {
            reason: "provide exactly one of content, copy_doc_path, or (deliverable_id + copy_doc_id)",
        });
    }

    let (canonical_project_dir, resolved_copy_doc_path, resolved_content) = if let Some(
        raw_content,
    ) = content
    {
        validate_copy_doc_content(raw_content)?;
        let canonical_project_dir = normalize_optional_project_dir(project_dir)?;
        (canonical_project_dir, None, raw_content.to_string())
    } else if let Some(raw_path) = copy_doc_path {
        let raw_project_dir = project_dir.ok_or(DaemonError::InvalidCopyGuideRequest {
            reason: "project_dir is required when evaluating a Copy Doc by copy_doc_path",
        })?;
        let normalized_path = validate_copy_doc_path(raw_path)?;
        let (canonical_dir, session_lock) = state
            .get_or_open_session(&raw_project_dir.to_string_lossy())
            .await?;
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let text = session
            .engine
            .copy_docs()
            .get(&normalized_path)
            .cloned()
            .ok_or_else(|| DaemonError::CopyDocNotFound {
                target: normalized_path.clone(),
            })?;
        drop(session);
        (Some(canonical_dir), Some(normalized_path), text)
    } else {
        let raw_project_dir = project_dir.ok_or(DaemonError::InvalidCopyGuideRequest {
                reason: "project_dir is required when evaluating a Copy Doc by deliverable_id and copy_doc_id",
            })?;
        let deliverable_id = deliverable_id.ok_or(DaemonError::InvalidCopyGuideRequest {
            reason: "deliverable_id is required",
        })?;
        let copy_doc_id = copy_doc_id.ok_or(DaemonError::InvalidCopyGuideRequest {
            reason: "copy_doc_id is required",
        })?;
        validate_identifier(deliverable_id, "deliverable_id")?;
        validate_identifier(copy_doc_id, "copy_doc_id")?;

        let (canonical_dir, session_lock) = state
            .get_or_open_session(&raw_project_dir.to_string_lossy())
            .await?;
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let (path, text) = {
            let project = session.engine.project();
            let deliverable = project.deliverables.get(deliverable_id).ok_or_else(|| {
                DaemonError::CopyDocNotFound {
                    target: format!("{deliverable_id}/{copy_doc_id}"),
                }
            })?;
            let copy_doc = deliverable
                .copy_docs
                .iter()
                .find(|doc| doc.id == copy_doc_id)
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: format!("{deliverable_id}/{copy_doc_id}"),
                })?;
            let path = copy_doc.path.clone();
            let text = session
                .engine
                .copy_docs()
                .get(&path)
                .cloned()
                .ok_or_else(|| DaemonError::CopyDocNotFound {
                    target: path.clone(),
                })?;
            (path, text)
        };
        drop(session);
        (Some(canonical_dir), Some(path), text)
    };

    let cfg_dir =
        resolve_plugin_config_dir(state, canonical_project_dir.as_deref(), config_override).await?;
    let registry = state
        .get_or_load_plugins(&cfg_dir, canonical_project_dir.as_deref())
        .await?;

    let evaluations = match platform_id {
        Some(platform_id) => {
            validate_identifier(platform_id, "platform_id")?;
            vec![registry.evaluate_copy_guide(platform_id, &resolved_content)?]
        }
        None => registry.evaluate_all_copy_guides(&resolved_content)?,
    };

    Ok(EvaluateCopyGuideResponse {
        project_dir: canonical_project_dir.map(|p| p.to_string_lossy().into_owned()),
        copy_doc_path: resolved_copy_doc_path,
        evaluations,
    })
}

/// Evaluates Copy Doc content for MCP callers.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn evaluate_copy_guide_tool(
    state: &AppState,
    project_dir: Option<&Path>,
    deliverable_id: Option<&str>,
    copy_doc_id: Option<&str>,
    copy_doc_path: Option<&str>,
    content: Option<&str>,
    platform_id: Option<&str>,
) -> Result<Value, DaemonError> {
    let response = evaluate_copy_guide_response(
        state,
        project_dir,
        deliverable_id,
        copy_doc_id,
        copy_doc_path,
        content,
        platform_id,
        None,
    )
    .await?;
    to_json_value(&response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_plugins_response() -> PluginsResponse {
        PluginsResponse {
            plugins: Vec::new(),
            platform_presets: Vec::new(),
            brand_kits: Vec::new(),
            media_tools: Vec::new(),
            skills: Vec::new(),
            copy_guides: Vec::new(),
            copy_templates: Vec::new(),
            caption_styles: Vec::new(),
            shader_effects: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn plugins_payload_for_kind_matches_expected_keys() {
        let all = plugins_payload_for_kind(empty_plugins_response(), None).expect("all payload");
        for key in [
            "plugins",
            "platform_presets",
            "brand_kits",
            "media_tools",
            "skills",
            "copy_guides",
            "copy_templates",
            "caption_styles",
            "shader_effects",
            "warnings",
        ] {
            assert!(all.get(key).is_some(), "all payload missing key `{key}`");
        }

        let skills =
            plugins_payload_for_kind(empty_plugins_response(), Some("skills")).expect("skills");
        assert_eq!(skills["kind"], "skills");
        assert!(skills["skills"].is_array());
        assert!(skills["warnings"].is_array());
        assert!(skills.get("shader_effects").is_none());

        let social = plugins_payload_for_kind(empty_plugins_response(), Some("social_copy"))
            .expect("social_copy");
        assert!(social["copy_guides"].is_array());
        assert!(social["copy_templates"].is_array());

        let shaders =
            plugins_payload_for_kind(empty_plugins_response(), Some("shaders")).expect("shaders");
        assert!(shaders["shader_effects"].is_array());
    }

    #[test]
    fn plugins_payload_for_kind_rejects_unknown_kind() {
        let err = plugins_payload_for_kind(empty_plugins_response(), Some("not-a-kind"));
        assert!(err.is_err());
    }

    #[test]
    fn normalize_optional_project_dir_rejects_traversal_and_non_dir() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        assert!(
            normalize_optional_project_dir(Some(Path::new("../outside"))).is_err(),
            "traversal path must be rejected"
        );
        let missing = tmp.path().join("missing");
        assert!(
            normalize_optional_project_dir(Some(&missing)).is_err(),
            "missing directory must be rejected"
        );
        let file = tmp.path().join("not-a-dir.txt");
        std::fs::write(&file, "x").expect("write file");
        assert!(
            normalize_optional_project_dir(Some(&file)).is_err(),
            "regular file must be rejected as project_dir"
        );

        let canonical = normalize_optional_project_dir(Some(tmp.path()))
            .expect("canonical dir")
            .expect("some canonical dir");
        assert!(canonical.is_absolute());
        assert_eq!(
            canonical,
            std::fs::canonicalize(tmp.path()).expect("canonical")
        );
    }
}
