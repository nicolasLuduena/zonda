use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use zonda_doc::{
    DocError, PROJECT_FILE_NAME, create_project_in_dir, create_project_in_root,
    inspect_missing_media, validate_no_traversal, verify_existing_child_within_root,
};

use crate::error::DaemonError;
use crate::protocol::{ProjectInfoResponse, WsServerMessage};
use crate::registry::ProjectRegistry;
use crate::server::{AppState, ProjectSession};
use crate::time::now_rfc3339;

const TRASH_DIR_NAME: &str = "trash";
const MAX_TRASH_SLUG_CHARS: usize = 48;

static TRASH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Validates an existing Project directory path before opening, switching, or trashing:
/// rejects empty strings, lexical traversal (`..` / NUL), leaf symlinks on the directory itself,
/// non-directories, missing `zonda.json`, or symlinked/escaping `zonda.json`.
pub(crate) fn validate_existing_project_dir_no_symlinks(
    raw_path: &str,
) -> Result<PathBuf, DaemonError> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err(DaemonError::InvalidProjectLifecycle {
            reason: "project_dir must be a non-empty valid path".to_string(),
        });
    }
    let input = PathBuf::from(raw_path);
    validate_no_traversal(&input)?;
    // Strip trailing `/` and `/.` so POSIX `lstat` inspects the symlink itself instead of
    // dereferencing it through a trailing separator.
    let normalized: PathBuf = input.components().collect();

    let lstat = fs::symlink_metadata(&normalized).map_err(|source| DaemonError::Io {
        path: normalized.clone(),
        source,
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: normalized,
        }));
    }
    if !lstat.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: normalized,
        }));
    }

    let canonical = fs::canonicalize(&normalized).map_err(|source| DaemonError::Io {
        path: normalized,
        source,
    })?;
    if !canonical.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory { path: canonical }));
    }

    let raw_project_file = canonical.join(PROJECT_FILE_NAME);
    let file_lstat = fs::symlink_metadata(&raw_project_file).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            DaemonError::Doc(DocError::MissingProjectFile {
                path: raw_project_file.clone(),
            })
        } else {
            DaemonError::Io {
                path: raw_project_file.clone(),
                source,
            }
        }
    })?;
    if file_lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: raw_project_file,
        }));
    }
    let Some(checked_json) = verify_existing_child_within_root(&canonical, PROJECT_FILE_NAME)?
    else {
        return Err(DaemonError::Doc(DocError::MissingProjectFile {
            path: raw_project_file,
        }));
    };
    if !checked_json.is_file() {
        return Err(DaemonError::Doc(DocError::MissingProjectFile {
            path: checked_json,
        }));
    }

    Ok(canonical)
}

/// Shared daemon helper backing `GET /v1/projects` and MCP `list_projects`.
pub(crate) async fn list_projects_registry(
    state: &AppState,
    config_dir_override: Option<&str>,
) -> Result<ProjectRegistry, DaemonError> {
    let cfg_dir = state.resolve_effective_config_dir(config_dir_override)?;
    ProjectRegistry::load(&cfg_dir)
}

/// Shared daemon helper backing `POST /v1/projects/new` and MCP `create_project`.
///
/// MCP callers must always pass `dir_override = None`, `config_dir_override = None`, and
/// `projects_dir_override = None` so Projects are created strictly under the daemon's default
/// Projects root.
pub(crate) async fn create_project_in_state(
    state: &AppState,
    name: &str,
    dir_override: Option<&str>,
    config_dir_override: Option<&str>,
    projects_dir_override: Option<&str>,
    broadcast_refresh: bool,
) -> Result<ProjectInfoResponse, DaemonError> {
    let reg_guard = state.registry_lock.lock().await;
    let cfg_dir = state.resolve_effective_config_dir(config_dir_override)?;

    // Load and validate registry BEFORE touching project files on disk (preserves atomic behavior).
    let mut registry = ProjectRegistry::load(&cfg_dir)?;
    let now = now_rfc3339();

    // Removed from disk again unless every step below succeeds.
    let new_project = match dir_override {
        Some(raw_dir) => {
            let target = PathBuf::from(raw_dir);
            validate_no_traversal(&target)?;
            create_project_in_dir(&target, name, &now)?
        }
        None => {
            let projects_dir = state.resolve_effective_projects_dir(projects_dir_override)?;
            create_project_in_root(&projects_dir, name, &now)?
        }
    };

    // Open session in memory so immediate snapshots/txs work seamlessly.
    let session = ProjectSession::open(new_project.dir())?;
    let revision = session.engine.revision();

    registry.record_opened(new_project.dir(), &new_project.project().title, &now);
    registry.save(&cfg_dir)?;
    // Nothing may await between the save and this: a client that hangs up there would undo the
    // creation of a registered Project.
    let (canonical_dir, project) = new_project.keep();

    // Deleting a Project locks its slot first and then the registry.
    drop(reg_guard);
    state.project_slot(&canonical_dir).await.put(session).await;

    if broadcast_refresh {
        let _ = state.ws_tx.send(WsServerMessage::ProjectsListUpdated);
    }

    Ok(ProjectInfoResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        title: project.title.clone(),
        revision,
        project,
        missing_media: Vec::new(),
    })
}

/// Shared daemon helper backing `POST /v1/projects/open`, MCP `open_project`, and MCP `switch_project`.
pub(crate) async fn open_project_in_state(
    state: &AppState,
    raw_path: &str,
    config_dir_override: Option<&str>,
    broadcast_refresh: bool,
) -> Result<ProjectInfoResponse, DaemonError> {
    let cfg_dir = state.resolve_effective_config_dir(config_dir_override)?;
    let _ = ProjectRegistry::load(&cfg_dir)?;

    let checked_dir = validate_existing_project_dir_no_symlinks(raw_path)?;
    let checked_str = checked_dir.to_string_lossy().into_owned();
    let (canonical_dir, session_lock) = state.get_or_open_session(&checked_str).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let project = session.engine.project().clone();
    let revision = session.engine.revision();
    let missing_media = inspect_missing_media(&canonical_dir, &project)?;
    drop(session);

    // Not before the Project is open, which can take long: other Projects need the registry too.
    let _reg_guard = state.registry_lock.lock().await;
    // It may have been deleted meanwhile.
    validate_existing_project_dir_no_symlinks(raw_path)?;
    let mut registry = ProjectRegistry::load(&cfg_dir)?;
    let now = now_rfc3339();
    registry.record_opened(&canonical_dir, &project.title, &now);
    let _ = registry.save(&cfg_dir)?;

    if broadcast_refresh {
        let _ = state.ws_tx.send(WsServerMessage::ProjectsListUpdated);
    }

    Ok(ProjectInfoResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        title: project.title.clone(),
        revision,
        project,
        missing_media,
    })
}

/// MCP `list_projects` tool implementation: metadata-only listing from `ProjectRegistry`, newest first.
pub(crate) async fn list_projects_tool(state: &AppState) -> Result<Value, DaemonError> {
    let registry = list_projects_registry(state, None).await?;
    let projects: Vec<Value> = registry
        .projects
        .into_iter()
        .map(|entry| {
            json!({
                "project_dir": entry.path,
                "title": entry.title,
                "last_opened": entry.last_opened,
            })
        })
        .collect();
    Ok(json!({ "projects": projects }))
}

/// MCP `create_project` tool implementation: creates strictly inside the daemon's default Projects root.
pub(crate) async fn create_project_tool(state: &AppState, name: &str) -> Result<Value, DaemonError> {
    let info = create_project_in_state(state, name, None, None, None, true).await?;
    Ok(json!({
        "project_dir": info.project_dir,
        "title": info.title,
        "revision": info.revision,
    }))
}

/// MCP `open_project` tool implementation: opens and registers an existing Zonda Project.
pub(crate) async fn open_project_tool(
    state: &AppState,
    raw_path: &str,
) -> Result<Value, DaemonError> {
    let info = open_project_in_state(state, raw_path, None, true).await?;
    Ok(json!({
        "project_dir": info.project_dir,
        "title": info.title,
        "revision": info.revision,
    }))
}

/// MCP `switch_project` tool implementation: opens a registered or valid existing Zonda Project,
/// broadcasts `WsServerMessage::SwitchProjectRequested` + `WsServerMessage::ProjectsListUpdated`,
/// and leaves the originating chat thread bound to its original Project.
pub(crate) async fn switch_project_tool(
    state: &AppState,
    raw_path: &str,
) -> Result<Value, DaemonError> {
    let info = open_project_in_state(state, raw_path, None, false).await?;
    let _ = state
        .ws_tx
        .send(WsServerMessage::SwitchProjectRequested {
            project_dir: info.project_dir.clone(),
        });
    let _ = state.ws_tx.send(WsServerMessage::ProjectsListUpdated);

    Ok(json!({
        "project_dir": info.project_dir,
        "title": info.title,
        "revision": info.revision,
        "switched": true,
        "message": "Requested the Zonda UI to switch to this Project. The current chat thread remains bound to its original Project and is not rebound mid-flight; start or continue chat in the switched Project in the Zonda UI to receive a fresh project-scoped MCP token."
    }))
}

/// Shared non-destructive `delete_project` helper: validates path/symlinks/registration/exact title
/// and active daemon work, updates `ProjectRegistry`, atomically renames into
/// `<config_dir>/trash/<sanitized>-<timestamp>/`, tears down idle caches, and broadcasts
/// `ProjectsListUpdated`.
pub(crate) async fn delete_project_tool(
    state: &AppState,
    raw_path: &str,
    confirm_title: &str,
) -> Result<Value, DaemonError> {
    let canonical_target = validate_existing_project_dir_no_symlinks(raw_path)?;
    // Held until the folder is gone, so that no request reopens the Project, edits it or starts a
    // job for it in between.
    let slot = state.project_slot(&canonical_target).await;
    let project_hold = slot.hold().await;
    let _reg_guard = state.registry_lock.lock().await;
    let canonical_target = validate_existing_project_dir_no_symlinks(raw_path)?;

    let cfg_dir = state.resolve_effective_config_dir(None)?;
    let registry = ProjectRegistry::load(&cfg_dir)?;

    let Some(entry) = registry.find_by_path(&canonical_target).cloned() else {
        return Err(DaemonError::InvalidProjectLifecycle {
            reason: format!(
                "project `{}` is not registered in ProjectRegistry",
                canonical_target.display()
            ),
        });
    };

    if confirm_title != entry.title {
        return Err(DaemonError::InvalidProjectLifecycle {
            reason: "confirm_title does not exactly match the registered Project title".to_string(),
        });
    }

    if state
        .chats
        .has_active_session_or_turn_for_project(&canonical_target)
        .await
    {
        return Err(DaemonError::ProjectInUse {
            project_dir: canonical_target.to_string_lossy().into_owned(),
            reason: "project has an active chat turn or ACP session".to_string(),
        });
    }
    if state.exports.has_active_export_for_project(&canonical_target) {
        return Err(DaemonError::ProjectInUse {
            project_dir: canonical_target.to_string_lossy().into_owned(),
            reason: "project has an active export job".to_string(),
        });
    }
    if state
        .media_jobs
        .has_active_job_for_project(&canonical_target)
    {
        return Err(DaemonError::ProjectInUse {
            project_dir: canonical_target.to_string_lossy().into_owned(),
            reason: "project has an active media job".to_string(),
        });
    }
    if state
        .security
        .has_active_mcp_token_for_project(&canonical_target)
    {
        return Err(DaemonError::ProjectInUse {
            project_dir: canonical_target.to_string_lossy().into_owned(),
            reason: "project has an active MCP session token".to_string(),
        });
    }
    if state
        .has_active_ws_subscriber_for_project(&canonical_target)
        .await
    {
        return Err(DaemonError::ProjectInUse {
            project_dir: canonical_target.to_string_lossy().into_owned(),
            reason: "project is currently open in a connected WebSocket client session".to_string(),
        });
    }

    let canonical_trash = ensure_checked_trash_dir(&cfg_dir)?;
    if canonical_trash.starts_with(&canonical_target)
        || canonical_target.starts_with(&canonical_trash)
    {
        return Err(DaemonError::InvalidProjectLifecycle {
            reason: "project directory overlaps daemon trash directory".to_string(),
        });
    }

    let trash_dest = allocate_trash_destination(&canonical_trash, &entry.title)?;

    let mut without_target = registry.clone();
    let _ = without_target.remove_project(&canonical_target);
    // The registry goes first. If the daemon stops half-way, the Project is still where the
    // user left it and can be opened again, instead of listed but gone.
    without_target.save(&cfg_dir)?;
    if let Err(source) = fs::rename(&canonical_target, &trash_dest) {
        let move_error = DaemonError::Io {
            path: canonical_target.clone(),
            source,
        };
        return Err(match registry.save(&cfg_dir) {
            Ok(_) => move_error,
            Err(registry_error) => DaemonError::InvalidProjectLifecycle {
                reason: format!(
                    "the Project could not be moved to the trash ({move_error}) and is still \
                     in `{}`, but it could not be put back in the Project list \
                     ({registry_error}); open it from that folder to list it again",
                    canonical_target.display()
                ),
            },
        });
    }

    state.invalidate_project_caches(&canonical_target).await;
    drop(project_hold);
    state
        .chats
        .cleanup_idle_threads_for_project(&canonical_target)
        .await;
    state
        .exports
        .clear_terminal_exports_for_project(&canonical_target);
    state
        .media_jobs
        .clear_terminal_jobs_for_project(&canonical_target);
    state
        .security
        .revoke_mcp_session_tokens_for_project(&canonical_target);

    let _ = state.ws_tx.send(WsServerMessage::ProjectsListUpdated);

    let trashed_to = fs::canonicalize(&trash_dest).unwrap_or(trash_dest);
    Ok(json!({
        "project_dir": canonical_target.to_string_lossy(),
        "trashed_to": trashed_to.to_string_lossy(),
        "title": entry.title,
    }))
}

fn ensure_checked_trash_dir(cfg_dir: &Path) -> Result<PathBuf, DaemonError> {
    validate_no_traversal(cfg_dir)?;
    fs::create_dir_all(cfg_dir).map_err(|source| DaemonError::Io {
        path: cfg_dir.to_path_buf(),
        source,
    })?;
    let canonical_cfg = fs::canonicalize(cfg_dir).map_err(|source| DaemonError::Io {
        path: cfg_dir.to_path_buf(),
        source,
    })?;
    if !canonical_cfg.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: canonical_cfg,
        }));
    }

    let raw_trash = canonical_cfg.join(TRASH_DIR_NAME);
    match fs::symlink_metadata(&raw_trash) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal {
                    path: raw_trash,
                }));
            }
            if !meta.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory {
                    path: raw_trash,
                }));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&raw_trash).map_err(|source| DaemonError::Io {
                path: raw_trash.clone(),
                source,
            })?;
        }
        Err(source) => {
            return Err(DaemonError::Io {
                path: raw_trash,
                source,
            });
        }
    }

    let Some(checked_trash) = verify_existing_child_within_root(&canonical_cfg, TRASH_DIR_NAME)?
    else {
        return Err(DaemonError::Io {
            path: raw_trash,
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "trash directory vanished during validation",
            ),
        });
    };
    if !checked_trash.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: checked_trash,
        }));
    }
    Ok(checked_trash)
}

fn sanitize_trash_slug(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if out.len() >= MAX_TRASH_SLUG_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed.to_string()
    }
}

fn compact_timestamp_for_filename(rfc3339: &str) -> String {
    let compact: String = rfc3339
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if compact.is_empty() {
        "0".to_string()
    } else {
        compact
    }
}

fn allocate_trash_destination(
    canonical_trash: &Path,
    title: &str,
) -> Result<PathBuf, DaemonError> {
    let slug = sanitize_trash_slug(title);
    let ts = compact_timestamp_for_filename(&now_rfc3339());
    let pid = std::process::id();

    for _ in 0..64 {
        let seq = TRASH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let folder_name = format!("{slug}-{ts}-{pid}-{seq}");
        let candidate = canonical_trash.join(&folder_name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }

    Err(DaemonError::InvalidProjectLifecycle {
        reason: "unable to allocate unique destination inside daemon trash directory".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use zonda_doc::init_project_in_dir;

    use super::*;

    #[test]
    fn sanitize_trash_slug_normalizes_titles_and_bounds_length() {
        assert_eq!(sanitize_trash_slug("Launch Campaign 2026!"), "launch-campaign-2026");
        assert_eq!(sanitize_trash_slug("   ...///   "), "project");
        let long = "a".repeat(120);
        assert_eq!(sanitize_trash_slug(&long).len(), MAX_TRASH_SLUG_CHARS);
    }

    #[test]
    fn validate_existing_project_dir_rejects_traversal_and_missing_project_file() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        assert!(validate_existing_project_dir_no_symlinks("").is_err());
        assert!(validate_existing_project_dir_no_symlinks("../escape").is_err());
        assert!(validate_existing_project_dir_no_symlinks(&tmp.path().to_string_lossy()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn validate_existing_project_dir_rejects_symlinks_with_trailing_slash_and_curdir() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (real_proj, _) = init_project_in_dir(
            &tmp.path().join("real-proj"),
            "Real Project",
            "2026-12-19T10:00:00Z",
        )
        .expect("init real project");

        let link = tmp.path().join("link-proj");
        std::os::unix::fs::symlink(&real_proj, &link).expect("create dir symlink");

        let bare = link.to_string_lossy().into_owned();
        let with_slash = format!("{bare}/");
        let with_curdir = format!("{bare}/.");
        let with_multi_slash = format!("{bare}///");

        for candidate in [&bare, &with_slash, &with_curdir, &with_multi_slash] {
            assert!(
                matches!(
                    validate_existing_project_dir_no_symlinks(candidate),
                    Err(DaemonError::Doc(DocError::PathTraversal { .. }))
                ),
                "expected PathTraversal for symlink candidate `{candidate}`"
            );
        }

        // Real directory (with or without trailing slash) still validates cleanly.
        let real_str = real_proj.to_string_lossy().into_owned();
        assert_eq!(
            validate_existing_project_dir_no_symlinks(&real_str).expect("bare real dir"),
            real_proj
        );
        assert_eq!(
            validate_existing_project_dir_no_symlinks(&format!("{real_str}/"))
                .expect("real dir with trailing slash"),
            real_proj
        );
    }
}
