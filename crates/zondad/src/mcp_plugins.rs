//! MCP plugin, styling, effects, and copy-helper tool implementations (Issue #114 Wave 1).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};
use zonda_acp::{CreateBrandKitHostRequest, TurnSnapshotContext};
use zonda_doc::{
    DocError, PROJECT_FILE_NAME, ShaderParamValue, validate_copy_doc_content,
    validate_copy_doc_path, validate_identifier, validate_no_traversal, write_atomic,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyClipTransitionOptions, ApplyShaderFilterOptions,
    BRAND_KIT_MANIFEST_FILE_NAME, BrandKitManifest, CopyTemplateInstantiateOptions,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginError, PluginRegistry, PluginSource,
    ShaderFilterTarget, brand_kit_pack_dir_name, validate_optional_brand_logo_within_root,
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

struct WrittenBrandKitManifest {
    canonical_plugins_dir: PathBuf,
    canonical_pack_dir: PathBuf,
    canonical_manifest_path: PathBuf,
    created_plugins_dir: bool,
    created_pack_dir: bool,
    previous_bytes: Option<Vec<u8>>,
}

fn ensure_checked_non_symlink_plugin_dir(
    canonical_parent: &Path,
    child_name: &str,
) -> Result<(PathBuf, bool), DaemonError> {
    let candidate = canonical_parent.join(child_name);
    let existed = match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: candidate }));
            }
            if !meta.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory { path: candidate }));
            }
            true
        }
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(source) => {
            return Err(DaemonError::Io {
                path: candidate,
                source,
            });
        }
    };

    let created = if !existed {
        match fs::create_dir(&candidate) {
            Ok(()) => true,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => false,
            Err(source) => {
                return Err(DaemonError::Io {
                    path: candidate,
                    source,
                });
            }
        }
    } else {
        false
    };

    let meta = fs::symlink_metadata(&candidate).map_err(|source| DaemonError::Io {
        path: candidate.clone(),
        source,
    })?;
    if meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal { path: candidate }));
    }
    if !meta.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory { path: candidate }));
    }

    let canonical = fs::canonicalize(&candidate).map_err(|source| DaemonError::Io {
        path: candidate.clone(),
        source,
    })?;
    if !canonical.starts_with(canonical_parent) {
        return Err(DaemonError::Doc(DocError::PathTraversal { path: canonical }));
    }
    Ok((canonical, created))
}

fn write_project_local_brand_kit_blocking(
    canonical_dir: &Path,
    brand_kit_id: &str,
    pack_dir_name: &str,
    manifest_bytes: &[u8],
    overwrite: bool,
) -> Result<WrittenBrandKitManifest, DaemonError> {
    // Pre-check existing plugins/, <pack-dir>/, and brand-kit.json WITHOUT creating directories
    // so rejected symlinks or overwrite=false conflicts leave disk completely untouched.
    let plugins_candidate = canonical_dir.join(PLUGINS_DIR_NAME);
    let plugins_exists = match fs::symlink_metadata(&plugins_candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: plugins_candidate,
                }));
            }
            if !meta.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory {
                    path: plugins_candidate,
                }));
            }
            let canonical_plugins =
                fs::canonicalize(&plugins_candidate).map_err(|source| DaemonError::Io {
                    path: plugins_candidate.clone(),
                    source,
                })?;
            if !canonical_plugins.starts_with(canonical_dir) {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: canonical_plugins,
                }));
            }

            let pack_candidate = canonical_plugins.join(pack_dir_name);
            match fs::symlink_metadata(&pack_candidate) {
                Ok(pack_meta) => {
                    if pack_meta.file_type().is_symlink() {
                        return Err(DaemonError::Doc(DocError::PathTraversal {
                            path: pack_candidate,
                        }));
                    }
                    if !pack_meta.is_dir() {
                        return Err(DaemonError::Doc(DocError::NotADirectory {
                            path: pack_candidate,
                        }));
                    }
                    let canonical_pack =
                        fs::canonicalize(&pack_candidate).map_err(|source| DaemonError::Io {
                            path: pack_candidate.clone(),
                            source,
                        })?;
                    if !canonical_pack.starts_with(&canonical_plugins) {
                        return Err(DaemonError::Doc(DocError::PathTraversal {
                            path: canonical_pack,
                        }));
                    }
                    let manifest_candidate = canonical_pack.join(BRAND_KIT_MANIFEST_FILE_NAME);
                    match fs::symlink_metadata(&manifest_candidate) {
                        Ok(file_meta) => {
                            if file_meta.file_type().is_symlink() {
                                return Err(DaemonError::Doc(DocError::PathTraversal {
                                    path: manifest_candidate,
                                }));
                            }
                            if !file_meta.is_file() {
                                return Err(DaemonError::NotAFile {
                                    path: manifest_candidate,
                                });
                            }
                            let canonical_file = fs::canonicalize(&manifest_candidate).map_err(
                                |source| DaemonError::Io {
                                    path: manifest_candidate.clone(),
                                    source,
                                },
                            )?;
                            if !canonical_file.starts_with(&canonical_pack) {
                                return Err(DaemonError::Doc(DocError::PathTraversal {
                                    path: canonical_file,
                                }));
                            }
                            if !overwrite {
                                return Err(DaemonError::Plugin(PluginError::InvalidField {
                                    field: "brand_kit.id",
                                    reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
                                }));
                            }
                        }
                        Err(err) if err.kind() == ErrorKind::NotFound => {}
                        Err(source) => {
                            return Err(DaemonError::Io {
                                path: manifest_candidate,
                                source,
                            });
                        }
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(DaemonError::Io {
                        path: pack_candidate,
                        source,
                    });
                }
            }
            true
        }
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(source) => {
            return Err(DaemonError::Io {
                path: plugins_candidate,
                source,
            });
        }
    };

    if !overwrite && plugins_exists {
        let existing_registry = PluginRegistry::discover(None, Some(canonical_dir))?;
        if existing_registry
            .brand_kit(brand_kit_id)
            .is_some_and(|resolved| resolved.source == PluginSource::ProjectLocal)
        {
            return Err(DaemonError::Plugin(PluginError::InvalidField {
                field: "brand_kit.id",
                reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
            }));
        }
    }

    let (canonical_plugins_dir, created_plugins_dir) =
        ensure_checked_non_symlink_plugin_dir(canonical_dir, PLUGINS_DIR_NAME)?;
    let (canonical_pack_dir, created_pack_dir) =
        match ensure_checked_non_symlink_plugin_dir(&canonical_plugins_dir, pack_dir_name) {
            Ok(res) => res,
            Err(err) => {
                if created_plugins_dir {
                    let _ = fs::remove_dir(&canonical_plugins_dir);
                }
                return Err(err);
            }
        };

    let manifest_candidate = canonical_pack_dir.join(BRAND_KIT_MANIFEST_FILE_NAME);
    let previous_bytes = match fs::symlink_metadata(&manifest_candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: manifest_candidate,
                }));
            }
            if !meta.is_file() {
                return Err(DaemonError::NotAFile {
                    path: manifest_candidate,
                });
            }
            if !overwrite {
                return Err(DaemonError::Plugin(PluginError::InvalidField {
                    field: "brand_kit.id",
                    reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
                }));
            }
            let bytes = fs::read(&manifest_candidate).map_err(|source| DaemonError::Io {
                path: manifest_candidate.clone(),
                source,
            })?;
            Some(bytes)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(source) => {
            return Err(DaemonError::Io {
                path: manifest_candidate,
                source,
            });
        }
    };

    let written_path = write_atomic(
        &canonical_pack_dir,
        BRAND_KIT_MANIFEST_FILE_NAME,
        manifest_bytes,
    )?;
    let written_meta = fs::symlink_metadata(&written_path).map_err(|source| DaemonError::Io {
        path: written_path.clone(),
        source,
    })?;
    if written_meta.file_type().is_symlink() || !written_meta.is_file() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: written_path,
        }));
    }
    let canonical_manifest_path =
        fs::canonicalize(&written_path).map_err(|source| DaemonError::Io {
            path: written_path.clone(),
            source,
        })?;
    if !canonical_manifest_path.starts_with(&canonical_pack_dir) {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: canonical_manifest_path,
        }));
    }

    Ok(WrittenBrandKitManifest {
        canonical_plugins_dir,
        canonical_pack_dir,
        canonical_manifest_path,
        created_plugins_dir,
        created_pack_dir,
        previous_bytes,
    })
}

fn rollback_written_brand_kit_blocking(written: WrittenBrandKitManifest) {
    if let Some(prev) = written.previous_bytes {
        let _ = write_atomic(
            &written.canonical_pack_dir,
            BRAND_KIT_MANIFEST_FILE_NAME,
            &prev,
        );
    } else {
        let _ = fs::remove_file(&written.canonical_manifest_path);
        if written.created_pack_dir {
            let _ = fs::remove_dir(&written.canonical_pack_dir);
        }
        if written.created_plugins_dir {
            let _ = fs::remove_dir(&written.canonical_plugins_dir);
        }
    }
}

fn build_and_validate_brand_kit_manifest(
    request: CreateBrandKitHostRequest,
) -> Result<(BrandKitManifest, Vec<u8>, bool), DaemonError> {
    let CreateBrandKitHostRequest {
        id,
        name,
        version,
        description,
        palette,
        typography,
        font_sizes,
        logo_path,
        voice_notes,
        overwrite,
    } = request;

    if !palette.is_object() {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "palette must be a JSON object mapping token names to hex or RGBA colors",
        }));
    }

    let mut raw_obj = serde_json::Map::new();
    raw_obj.insert(
        "schema_version".to_string(),
        json!(PLUGIN_MANIFEST_SCHEMA_VERSION),
    );
    raw_obj.insert("id".to_string(), json!(id));
    raw_obj.insert("name".to_string(), json!(name));
    raw_obj.insert("version".to_string(), json!(version));
    if let Some(desc) = description {
        raw_obj.insert("description".to_string(), json!(desc));
    }
    raw_obj.insert("palette".to_string(), palette);
    if !typography.is_empty() {
        raw_obj.insert("typography".to_string(), to_json_value(&typography)?);
    }
    if !font_sizes.is_empty() {
        raw_obj.insert("font_sizes".to_string(), to_json_value(&font_sizes)?);
    }
    if let Some(logo) = logo_path {
        raw_obj.insert("logo_path".to_string(), json!(logo));
    }
    if let Some(notes) = voice_notes {
        raw_obj.insert("voice_notes".to_string(), json!(notes));
    }

    let raw_bytes = serde_json::to_vec(&Value::Object(raw_obj))
        .map_err(|source| DaemonError::MalformedJson { source })?;
    let manifest = BrandKitManifest::from_json_bytes(&raw_bytes)?;

    let mut pretty_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|source| DaemonError::MalformedJson { source })?;
    pretty_bytes.push(b'\n');
    // Re-validate the canonical pretty-printed bytes so serialization expansion cannot exceed
    // `PluginParseLimits::default().max_bytes` or fail discovery round-tripping.
    let validated_roundtrip = BrandKitManifest::from_json_bytes(&pretty_bytes)?;

    Ok((validated_roundtrip, pretty_bytes, overwrite))
}

/// Authors or updates a validated project-local declarative Brand Kit manifest under
/// `<project>/plugins/<pack-dir>/brand-kit.json`, reloads plugin discovery for the Project,
/// and returns structured metadata without automatically applying the kit.
pub(crate) async fn create_brand_kit_tool(
    state: &AppState,
    project_dir: &Path,
    request: CreateBrandKitHostRequest,
) -> Result<Value, DaemonError> {
    validate_no_traversal(project_dir)?;
    let project_lstat = fs::symlink_metadata(project_dir).map_err(|source| DaemonError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if project_lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: project_dir.to_path_buf(),
        }));
    }
    if !project_lstat.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: project_dir.to_path_buf(),
        }));
    }

    // Verify the target is a real Zonda Project (`zonda.json` exists, parses, and stays within root).
    let (canonical_dir, _session_lock) = state
        .get_or_open_session(&project_dir.to_string_lossy())
        .await?;
    let project_file = canonical_dir.join(PROJECT_FILE_NAME);
    let project_file_lstat =
        fs::symlink_metadata(&project_file).map_err(|source| DaemonError::Io {
            path: project_file.clone(),
            source,
        })?;
    if project_file_lstat.file_type().is_symlink() || !project_file_lstat.is_file() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: project_file,
        }));
    }

    let (manifest, manifest_bytes, overwrite) = build_and_validate_brand_kit_manifest(request)?;
    let pack_dir_name = brand_kit_pack_dir_name(&manifest.id)?;

    if let Some(ref logo_path) = manifest.logo_path {
        validate_optional_brand_logo_within_root(&canonical_dir, logo_path)?;
    }

    let _write_guard = state.brand_kit_write_lock.lock().await;
    let cfg_dir = resolve_plugin_config_dir(state, Some(&canonical_dir), None).await?;

    let write_dir = canonical_dir.clone();
    let write_id = manifest.id.clone();
    let write_pack = pack_dir_name.clone();
    let write_bytes = manifest_bytes;
    let written = tokio::task::spawn_blocking(move || {
        write_project_local_brand_kit_blocking(
            &write_dir,
            &write_id,
            &write_pack,
            &write_bytes,
            overwrite,
        )
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("brand kit write task failed: {err}"),
    })??;

    let canonical_manifest_str = written.canonical_manifest_path.to_string_lossy().into_owned();
    let canonical_pack_str = written.canonical_pack_dir.to_string_lossy().into_owned();
    let canonical_pack_prefix = format!("{canonical_pack_str}/");
    let overwritten = written.previous_bytes.is_some();

    let reload_result = state
        .reload_plugins(&cfg_dir, Some(&canonical_dir))
        .await;
    let verification_error: Option<DaemonError> = match &reload_result {
        Ok(registry) => {
            let related_warning = registry.warnings().iter().find(|w| {
                w.path == canonical_manifest_str
                    || w.path == canonical_pack_str
                    || w.path.starts_with(&canonical_pack_prefix)
            });
            if let Some(warning) = related_warning {
                Some(DaemonError::Plugin(PluginError::InvalidField {
                    field: "brand_kit",
                    reason: match warning.code {
                        zonda_plugin::PluginWarningCode::PathTraversal => {
                            "plugin discovery rejected Brand Kit due to path traversal or symlink escape"
                        }
                        zonda_plugin::PluginWarningCode::ManifestTooLarge => {
                            "plugin discovery rejected Brand Kit because manifest exceeds size limit"
                        }
                        zonda_plugin::PluginWarningCode::NestingTooDeep => {
                            "plugin discovery rejected Brand Kit because JSON nesting exceeds depth limit"
                        }
                        _ => "plugin discovery emitted a warning for the written Brand Kit manifest",
                    },
                }))
            } else {
                match registry.brand_kit(&manifest.id) {
                    Some(resolved)
                        if resolved.source == PluginSource::ProjectLocal
                            && resolved.manifest_path.as_deref()
                                == Some(canonical_manifest_str.as_str()) =>
                    {
                        None
                    }
                    _ => Some(DaemonError::Plugin(PluginError::InvalidField {
                        field: "brand_kit",
                        reason: "written Brand Kit was not resolved as the active project-local manifest after plugin reload",
                    })),
                }
            }
        }
        Err(_) => None,
    };

    let registry = match (reload_result, verification_error) {
        (Ok(registry), None) => registry,
        (Err(err), _) => {
            let _ = tokio::task::spawn_blocking(move || rollback_written_brand_kit_blocking(written))
                .await;
            let _ = state.reload_plugins(&cfg_dir, Some(&canonical_dir)).await;
            return Err(err);
        }
        (Ok(_), Some(err)) => {
            let _ = tokio::task::spawn_blocking(move || rollback_written_brand_kit_blocking(written))
                .await;
            let _ = state.reload_plugins(&cfg_dir, Some(&canonical_dir)).await;
            return Err(err);
        }
    };

    let Some(resolved) = registry.brand_kit(&manifest.id) else {
        return Err(DaemonError::Plugin(PluginError::BrandKitNotFound {
            brand_kit_id: manifest.id,
        }));
    };
    let relative_manifest_path =
        format!("{PLUGINS_DIR_NAME}/{pack_dir_name}/{BRAND_KIT_MANIFEST_FILE_NAME}");

    Ok(json!({
        "project_dir": canonical_dir.to_string_lossy(),
        "brand_kit_id": resolved.brand_kit.id,
        "plugin_id": resolved.plugin_id,
        "name": resolved.brand_kit.name,
        "version": resolved.brand_kit.version,
        "source": resolved.source,
        "manifest_path": relative_manifest_path,
        "overwritten": overwritten,
        "applied": false,
        "brand_kit": resolved.brand_kit,
    }))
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

    #[test]
    fn build_and_validate_brand_kit_manifest_rejects_non_object_palette_and_pretty_size_overflow() {
        let non_object = CreateBrandKitHostRequest {
            id: "acme.brand.bad".to_string(),
            name: "Bad".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            palette: json!(["#112233"]),
            typography: BTreeMap::new(),
            font_sizes: BTreeMap::new(),
            logo_path: None,
            voice_notes: None,
            overwrite: false,
        };
        assert!(build_and_validate_brand_kit_manifest(non_object).is_err());

        // Compact JSON under 256 KiB that expands past 256 KiB when pretty-printed with RGBA colors.
        let mut palette = serde_json::Map::new();
        for i in 0..64 {
            palette.insert(format!("c{i}"), json!("#112233"));
        }
        let filler = "a".repeat(zonda_plugin::DEFAULT_MAX_PLUGIN_MANIFEST_BYTES - 2048);
        let boundary = CreateBrandKitHostRequest {
            id: "acme.brand.boundary".to_string(),
            name: "Boundary".to_string(),
            version: "1.0.0".to_string(),
            description: Some(filler),
            palette: Value::Object(palette),
            typography: BTreeMap::new(),
            font_sizes: BTreeMap::new(),
            logo_path: None,
            voice_notes: None,
            overwrite: false,
        };
        assert!(
            build_and_validate_brand_kit_manifest(boundary).is_err(),
            "pretty-printed manifest exceeding DEFAULT_MAX_PLUGIN_MANIFEST_BYTES must be rejected"
        );
    }

    #[test]
    fn rollback_written_brand_kit_cleans_created_dirs_and_restores_previous_bytes() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let canonical = fs::canonicalize(tmp.path()).expect("canonical");
        let pack_dir_name = brand_kit_pack_dir_name("acme.brand.rollback").expect("pack dir");
        let v1_bytes = br#"{"v":1}"#;
        let written = write_project_local_brand_kit_blocking(
            &canonical,
            "acme.brand.rollback",
            &pack_dir_name,
            v1_bytes,
            false,
        )
        .expect("write v1");
        assert!(written.created_plugins_dir);
        assert!(written.created_pack_dir);
        assert!(written.previous_bytes.is_none());
        assert!(written.canonical_manifest_path.is_file());

        // Rolling back a brand-new write removes the file and empty created dirs.
        rollback_written_brand_kit_blocking(written);
        assert!(!canonical.join(PLUGINS_DIR_NAME).exists());

        // Now write v1, overwrite with v2, then roll back v2 -> v1 bytes restored.
        let _first = write_project_local_brand_kit_blocking(
            &canonical,
            "acme.brand.rollback",
            &pack_dir_name,
            v1_bytes,
            false,
        )
        .expect("write v1 again");
        let v2_bytes = br#"{"v":2}"#;
        let second = write_project_local_brand_kit_blocking(
            &canonical,
            "acme.brand.rollback",
            &pack_dir_name,
            v2_bytes,
            true,
        )
        .expect("overwrite v2");
        assert!(!second.created_plugins_dir);
        assert!(!second.created_pack_dir);
        assert_eq!(second.previous_bytes.as_deref(), Some(v1_bytes.as_slice()));
        let manifest_path = second.canonical_manifest_path.clone();

        rollback_written_brand_kit_blocking(second);
        assert_eq!(fs::read(&manifest_path).expect("read restored"), v1_bytes);
    }
}
