//! MCP plugin, styling, effects, and copy-helper tool implementations (Issue #114 Wave 1).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};
use zonda_acp::{CreateBrandKitHostRequest, TurnSnapshotContext};
use zonda_doc::{
    DocError, PROJECT_FILE_NAME, ParseLimits, ShaderParamValue, read_bounded_file,
    validate_copy_doc_content, validate_copy_doc_path, validate_identifier, validate_no_traversal,
    write_atomic,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyClipTransitionOptions, ApplyShaderFilterOptions,
    BRAND_KIT_MANIFEST_FILE_NAME, BrandKitManifest, CopyTemplateInstantiateOptions,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, MAX_BRAND_KIT_COLORS,
    MAX_BRAND_KIT_FONT_SIZES, MAX_BRAND_KIT_FONTS, MAX_BRAND_LOGO_PATH_BYTES,
    MAX_BRAND_VOICE_NOTES_BYTES, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginError,
    PluginRegistry, PluginSource, ShaderFilterTarget, brand_kit_pack_dir_name,
    validate_optional_brand_logo_within_root,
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
    target_parent_dir: PathBuf,
    target_file_name: String,
    canonical_manifest_path: PathBuf,
    relative_manifest_path: String,
    pack_dir_owned: bool,
    created_plugins_dir: bool,
    created_pack_dir: bool,
    previous_bytes: Option<Vec<u8>>,
}

/// Normalizes a directory path by stripping trailing slashes and `.` segments before calling
/// `symlink_metadata` so POSIX `lstat` cannot silently follow a symlink via trailing `/` or `/.`.
pub(crate) fn ensure_non_symlink_directory(path: &Path) -> Result<PathBuf, DaemonError> {
    validate_no_traversal(path)?;
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: path.to_path_buf(),
        }));
    }
    let meta = fs::symlink_metadata(&normalized).map_err(|source| DaemonError::Io {
        path: normalized.clone(),
        source,
    })?;
    if meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal { path: normalized }));
    }
    if !meta.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory { path: normalized }));
    }
    Ok(normalized)
}

/// Ensures `canonical_parent/<child_name>` exists as a real non-symlink directory staying strictly
/// inside `canonical_parent`, returning `(canonical_child, created_now)`.
pub(crate) fn ensure_checked_non_symlink_subdir(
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

fn check_existing_non_symlink_subdir(
    canonical_parent: &Path,
    child_name: &str,
) -> Result<Option<PathBuf>, DaemonError> {
    let candidate = canonical_parent.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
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
            Ok(Some(canonical))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DaemonError::Io {
            path: candidate,
            source,
        }),
    }
}

fn check_existing_non_symlink_file(
    canonical_parent: &Path,
    file_name: &str,
) -> Result<Option<PathBuf>, DaemonError> {
    let candidate = canonical_parent.join(file_name);
    match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: candidate }));
            }
            if !meta.is_file() {
                return Err(DaemonError::NotAFile { path: candidate });
            }
            let canonical = fs::canonicalize(&candidate).map_err(|source| DaemonError::Io {
                path: candidate.clone(),
                source,
            })?;
            if !canonical.starts_with(canonical_parent) {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: canonical }));
            }
            Ok(Some(canonical))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DaemonError::Io {
            path: candidate,
            source,
        }),
    }
}

fn verify_existing_manifest_within_plugins(
    canonical_plugins_dir: &Path,
    existing_manifest_path: &Path,
) -> Result<(PathBuf, String, bool), DaemonError> {
    let rel = existing_manifest_path
        .strip_prefix(canonical_plugins_dir)
        .map_err(|_| DaemonError::Doc(DocError::PathTraversal {
            path: existing_manifest_path.to_path_buf(),
        }))?;
    let mut parts: Vec<String> = Vec::new();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(seg) => {
                let Some(seg_str) = seg.to_str() else {
                    return Err(DaemonError::Doc(DocError::PathTraversal {
                        path: existing_manifest_path.to_path_buf(),
                    }));
                };
                parts.push(seg_str.to_string());
            }
            _ => {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: existing_manifest_path.to_path_buf(),
                }));
            }
        }
    }
    let Some((file_name, dir_parts)) = parts.split_last() else {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: existing_manifest_path.to_path_buf(),
        }));
    };

    let mut parent = canonical_plugins_dir.to_path_buf();
    for dir_seg in dir_parts {
        parent = check_existing_non_symlink_subdir(&parent, dir_seg)?.ok_or_else(|| {
            DaemonError::Doc(DocError::PathTraversal {
                path: parent.join(dir_seg),
            })
        })?;
    }
    let _ = check_existing_non_symlink_file(&parent, file_name)?.ok_or_else(|| {
        DaemonError::Doc(DocError::PathTraversal {
            path: parent.join(file_name),
        })
    })?;
    let pack_dir_owned = !dir_parts.is_empty();
    Ok((parent, file_name.clone(), pack_dir_owned))
}

fn format_project_relative_path(
    canonical_project_dir: &Path,
    canonical_file: &Path,
) -> Result<String, DaemonError> {
    let rel = canonical_file
        .strip_prefix(canonical_project_dir)
        .map_err(|_| DaemonError::Doc(DocError::PathTraversal {
            path: canonical_file.to_path_buf(),
        }))?;
    let mut segments = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err(DaemonError::Doc(DocError::PathTraversal {
                        path: canonical_file.to_path_buf(),
                    }));
                };
                segments.push(s);
            }
            _ => {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: canonical_file.to_path_buf(),
                }));
            }
        }
    }
    Ok(segments.join("/"))
}

fn brand_kit_manifest_parse_limits() -> ParseLimits {
    ParseLimits {
        max_bytes: DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
        max_depth: DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    }
}

fn write_project_local_brand_kit_blocking(
    canonical_dir: &Path,
    brand_kit_id: &str,
    pack_dir_name: &str,
    manifest_bytes: &[u8],
    overwrite: bool,
) -> Result<WrittenBrandKitManifest, DaemonError> {
    // Pre-check existing plugins/, deterministic <pack-dir>/, and any existing project-local
    // manifest for `brand_kit_id` WITHOUT creating directories so rejected symlinks or
    // overwrite=false conflicts leave disk completely untouched.
    let existing_plugins_dir = check_existing_non_symlink_subdir(canonical_dir, PLUGINS_DIR_NAME)?;
    let mut existing_override_target: Option<(PathBuf, String, bool)> = None;

    if let Some(ref canonical_plugins) = existing_plugins_dir {
        if let Some(canonical_pack) =
            check_existing_non_symlink_subdir(canonical_plugins, pack_dir_name)?
            && check_existing_non_symlink_file(&canonical_pack, BRAND_KIT_MANIFEST_FILE_NAME)?
                .is_some()
            && !overwrite
        {
            return Err(DaemonError::Plugin(PluginError::InvalidField {
                field: "brand_kit.id",
                reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
            }));
        }

        let existing_registry = PluginRegistry::discover(None, Some(canonical_dir))?;
        if let Some(resolved) = existing_registry
            .brand_kit(brand_kit_id)
            .filter(|resolved| resolved.source == PluginSource::ProjectLocal)
        {
            if !overwrite {
                return Err(DaemonError::Plugin(PluginError::InvalidField {
                    field: "brand_kit.id",
                    reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
                }));
            }
            if let Some(ref existing_path) = resolved.manifest_path {
                existing_override_target = Some(verify_existing_manifest_within_plugins(
                    canonical_plugins,
                    Path::new(existing_path),
                )?);
            }
        }
    }

    let (
        canonical_plugins_dir,
        target_parent_dir,
        target_file_name,
        pack_dir_owned,
        created_plugins_dir,
        created_pack_dir,
    ) = if let (Some(canonical_plugins), Some((parent_dir, file_name, pack_owned))) =
        (existing_plugins_dir, existing_override_target)
    {
        (canonical_plugins, parent_dir, file_name, pack_owned, false, false)
    } else {
        let (canonical_plugins_dir, created_plugins_dir) =
            ensure_checked_non_symlink_subdir(canonical_dir, PLUGINS_DIR_NAME)?;
        let (canonical_pack_dir, created_pack_dir) =
            match ensure_checked_non_symlink_subdir(&canonical_plugins_dir, pack_dir_name) {
                Ok(res) => res,
                Err(err) => {
                    if created_plugins_dir {
                        let _ = fs::remove_dir(&canonical_plugins_dir);
                    }
                    return Err(err);
                }
            };
        (
            canonical_plugins_dir,
            canonical_pack_dir,
            BRAND_KIT_MANIFEST_FILE_NAME.to_string(),
            true,
            created_plugins_dir,
            created_pack_dir,
        )
    };

    let write_outcome = (|| -> Result<(PathBuf, Option<Vec<u8>>), DaemonError> {
        let previous_bytes =
            if let Some(existing_file) =
                check_existing_non_symlink_file(&target_parent_dir, &target_file_name)?
            {
                if !overwrite {
                    return Err(DaemonError::Plugin(PluginError::InvalidField {
                        field: "brand_kit.id",
                        reason: "a project-local Brand Kit with this id already exists; pass overwrite=true to update it",
                    }));
                }
                let bytes = read_bounded_file(&existing_file, brand_kit_manifest_parse_limits())?;
                Some(bytes)
            } else {
                None
            };

        let written_path = write_atomic(&target_parent_dir, &target_file_name, manifest_bytes)?;
        let canonical_manifest_path =
            check_existing_non_symlink_file(&target_parent_dir, &target_file_name)?.ok_or_else(
                || DaemonError::Doc(DocError::PathTraversal { path: written_path }),
            )?;
        Ok((canonical_manifest_path, previous_bytes))
    })();

    let (canonical_manifest_path, previous_bytes) = match write_outcome {
        Ok(res) => res,
        Err(err) => {
            if created_pack_dir {
                let _ = fs::remove_dir(&target_parent_dir);
            }
            if created_plugins_dir {
                let _ = fs::remove_dir(&canonical_plugins_dir);
            }
            return Err(err);
        }
    };

    let relative_manifest_path =
        format_project_relative_path(canonical_dir, &canonical_manifest_path)?;

    Ok(WrittenBrandKitManifest {
        canonical_plugins_dir,
        target_parent_dir,
        target_file_name,
        canonical_manifest_path,
        relative_manifest_path,
        pack_dir_owned,
        created_plugins_dir,
        created_pack_dir,
        previous_bytes,
    })
}

fn rollback_written_brand_kit_blocking(written: WrittenBrandKitManifest) {
    if let Some(prev) = written.previous_bytes {
        let _ = write_atomic(
            &written.target_parent_dir,
            &written.target_file_name,
            &prev,
        );
    } else {
        let _ = fs::remove_file(&written.canonical_manifest_path);
        if written.created_pack_dir {
            let _ = fs::remove_dir(&written.target_parent_dir);
        }
        if written.created_plugins_dir {
            let _ = fs::remove_dir(&written.canonical_plugins_dir);
        }
    }
}

fn precheck_brand_kit_request_bounds(
    request: &CreateBrandKitHostRequest,
) -> Result<(), DaemonError> {
    let Some(palette_map) = request.palette.as_object() else {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "palette must be a JSON object mapping token names to hex or RGBA colors",
        }));
    };
    if palette_map.is_empty() || palette_map.len() > MAX_BRAND_KIT_COLORS {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "palette must define between 1 and 64 color tokens",
        }));
    }
    if request.typography.len() > MAX_BRAND_KIT_FONTS {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.typography",
            reason: "typography exceeds maximum allowed font tokens (32)",
        }));
    }
    if request.font_sizes.len() > MAX_BRAND_KIT_FONT_SIZES {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.font_sizes",
            reason: "font_sizes exceeds maximum allowed entries (32)",
        }));
    }
    if let Some(ref logo) = request.logo_path
        && logo.len() > MAX_BRAND_LOGO_PATH_BYTES
    {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "logo_path exceeds maximum byte length",
        }));
    }
    if let Some(ref notes) = request.voice_notes
        && notes.len() > MAX_BRAND_VOICE_NOTES_BYTES
    {
        return Err(DaemonError::Plugin(PluginError::InvalidField {
            field: "brand_kit.voice_notes",
            reason: "voice_notes exceeds maximum allowed length (16 KiB)",
        }));
    }
    let approx_text_bytes = request
        .id
        .len()
        .saturating_add(request.name.len())
        .saturating_add(request.version.len())
        .saturating_add(request.description.as_ref().map_or(0, String::len))
        .saturating_add(request.logo_path.as_ref().map_or(0, String::len))
        .saturating_add(request.voice_notes.as_ref().map_or(0, String::len));
    if approx_text_bytes > DEFAULT_MAX_PLUGIN_MANIFEST_BYTES {
        return Err(DaemonError::Plugin(PluginError::ManifestTooLarge {
            actual: approx_text_bytes as u64,
            max: DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
        }));
    }
    Ok(())
}

fn build_and_validate_brand_kit_manifest(
    request: CreateBrandKitHostRequest,
) -> Result<(BrandKitManifest, Vec<u8>, bool), DaemonError> {
    precheck_brand_kit_request_bounds(&request)?;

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
    let normalized_project = ensure_non_symlink_directory(project_dir)?;
    let (manifest, manifest_bytes, overwrite) = build_and_validate_brand_kit_manifest(request)?;
    let pack_dir_name = brand_kit_pack_dir_name(&manifest.id)?;

    // Verify the target is a real Zonda Project (`zonda.json` exists, parses, and stays within root).
    let (canonical_dir, _session_lock) = state
        .get_or_open_session(&normalized_project.to_string_lossy())
        .await?;
    let _ = check_existing_non_symlink_file(&canonical_dir, PROJECT_FILE_NAME)?.ok_or_else(|| {
        DaemonError::Doc(DocError::PathTraversal {
            path: canonical_dir.join(PROJECT_FILE_NAME),
        })
    })?;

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
    let relative_manifest_path = written.relative_manifest_path.clone();
    let overwritten = written.previous_bytes.is_some();

    let reload_result = state
        .reload_plugins(&cfg_dir, Some(&canonical_dir))
        .await;
    let verification_error: Option<DaemonError> = match &reload_result {
        Ok(registry) => {
            let related_warning = registry.warnings().iter().find(|w| {
                let warn_path = Path::new(&w.path);
                warn_path == written.canonical_manifest_path
                    || (written.pack_dir_owned && warn_path.starts_with(&written.target_parent_dir))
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
        (Err(err), _) | (Ok(_), Some(err)) => {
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

    #[test]
    fn ensure_non_symlink_directory_rejects_trailing_slash_and_dot_on_symlink() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let real_dir = tmp.path().join("real-proj");
        fs::create_dir_all(&real_dir).expect("mkdir real");
        assert!(ensure_non_symlink_directory(&real_dir).is_ok());
        assert!(
            ensure_non_symlink_directory(Path::new(&format!("{}/", real_dir.display()))).is_ok()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let sym = tmp.path().join("sym-proj");
            symlink(&real_dir, &sym).expect("symlink");
            assert!(ensure_non_symlink_directory(&sym).is_err());
            assert!(
                ensure_non_symlink_directory(Path::new(&format!("{}/", sym.display()))).is_err(),
                "trailing slash must not bypass symlink rejection"
            );
            assert!(
                ensure_non_symlink_directory(Path::new(&format!("{}/.", sym.display()))).is_err(),
                "trailing /. must not bypass symlink rejection"
            );
            assert!(
                ensure_non_symlink_directory(Path::new(&format!("{}///", sym.display()))).is_err(),
                "multiple trailing slashes must not bypass symlink rejection"
            );
        }
    }

    #[test]
    fn overwrite_updates_preexisting_custom_pack_dir_in_place_and_bounds_existing_read() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let canonical = fs::canonicalize(tmp.path()).expect("canonical");
        let custom_dir = canonical.join(PLUGINS_DIR_NAME).join("studio");
        fs::create_dir_all(&custom_dir).expect("mkdir studio");
        let custom_manifest = custom_dir.join(BRAND_KIT_MANIFEST_FILE_NAME);
        let initial = serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "acme.brand.studio",
            "name": "Hand Authored",
            "version": "1.0.0",
            "palette": { "primary": "#112233" }
        }))
        .expect("serialize initial");
        fs::write(&custom_manifest, &initial).expect("write initial");

        let pack_dir_name = brand_kit_pack_dir_name("acme.brand.studio").expect("pack dir");
        let updated = serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "acme.brand.studio",
            "name": "Updated Via Tool",
            "version": "2.0.0",
            "palette": { "primary": "#445566" }
        }))
        .expect("serialize updated");

        // overwrite=false rejects without creating deterministic pack dir.
        assert!(
            write_project_local_brand_kit_blocking(
                &canonical,
                "acme.brand.studio",
                &pack_dir_name,
                &updated,
                false,
            )
            .is_err()
        );
        assert!(
            !canonical.join(PLUGINS_DIR_NAME).join(&pack_dir_name).exists(),
            "overwrite=false must not create duplicate pack dir"
        );

        // overwrite=true replaces plugins/studio/brand-kit.json in place without creating duplicates.
        let written = write_project_local_brand_kit_blocking(
            &canonical,
            "acme.brand.studio",
            &pack_dir_name,
            &updated,
            true,
        )
        .expect("overwrite custom pack dir in place");
        assert_eq!(written.relative_manifest_path, "plugins/studio/brand-kit.json");
        assert_eq!(written.canonical_manifest_path, custom_manifest);
        assert!(!canonical.join(PLUGINS_DIR_NAME).join(&pack_dir_name).exists());
        assert_eq!(fs::read(&custom_manifest).expect("read updated"), updated);

        // Oversized existing file (> 256 KiB) at target manifest is rejected by bounded read.
        let oversized_pack = canonical.join(PLUGINS_DIR_NAME).join(&pack_dir_name);
        fs::create_dir_all(&oversized_pack).expect("mkdir oversized pack");
        let oversized_file = oversized_pack.join(BRAND_KIT_MANIFEST_FILE_NAME);
        fs::write(
            &oversized_file,
            vec![b'x'; DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024],
        )
        .expect("write oversized file");
        let err = write_project_local_brand_kit_blocking(
            &canonical,
            "acme.brand.oversized-existing",
            &pack_dir_name,
            &updated,
            true,
        );
        assert!(
            err.is_err(),
            "oversized existing manifest must be rejected without unbounded allocation"
        );
    }
}
