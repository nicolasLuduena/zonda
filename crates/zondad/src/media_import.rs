//! Imports a media file into a Project, for the daemon and for `zonda import` without a daemon.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, MediaStorage, Project, SmartMedia, inspect_missing_media,
    load_project_dir, validate_asset_file_name, validate_identifier, validate_no_traversal,
};
use zonda_engine::{EngineError, ProjectEngine};
use zonda_media::{ImportOptions, ImportedFile, MediaError, import_media_file};
use zonda_proto::{Command, DocumentDiff, Transaction};
use zonda_render::imported_font;

use crate::error::DaemonError;
use crate::protocol::{ImportMediaRequest, ImportMediaResponse};
use crate::server::AppState;
use crate::time::now_rfc3339;
use crate::tx_commit::commit_with_turn_context;

/// Imports through the session of a running daemon and tells its clients.
pub(crate) async fn import_media_in_state(
    state: &AppState,
    req: ImportMediaRequest,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<ImportMediaResponse, DaemonError> {
    check_request(&req)?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let media_id = choose_media_id(&req, session.engine.project())?;
    let dir = canonical_dir.clone();
    let imported = tokio::task::spawn_blocking(move || copy_media_file(&dir, &req, &media_id))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("media import task failed: {err}"),
        })??;

    let committed = match add_media_transaction(&imported.media) {
        Ok(tx) => {
            commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await
        }
        Err(err) => Err(err),
    };
    let diff = committed.inspect_err(|_| discard_media_file(&canonical_dir, &imported))?;
    let project = session.engine.project().clone();
    drop(session);

    tokio::task::spawn_blocking(move || describe(&canonical_dir, &project, imported.media, diff))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("the media was imported, but describing it failed: {err}"),
        })
}

/// Imports without a daemon. Safe next to other processes that edit the Project, a daemon among
/// them: the edit is made on the Project as the last of them left it.
pub fn import_media(req: &ImportMediaRequest) -> Result<ImportMediaResponse, DaemonError> {
    check_request(req)?;
    let mut engine = ProjectEngine::open(Path::new(&req.project_dir))?;
    let dir = engine.project_dir().to_path_buf();
    loop {
        // Probing and copying can take long, so others may edit the Project meanwhile.
        let media_id = choose_media_id(req, engine.project())?;
        let mut imported = copy_media_file(&dir, req, &media_id)?;

        // Held until a failed import has removed its file, or another import could start to use it.
        let lock = engine
            .lock_for_edit()
            .inspect_err(|_| discard_media_file(&dir, &imported))?;
        if imported.media.storage != MediaStorage::PathReference
            && !dir.join(&imported.media.asset_path).is_file()
        {
            // The file was there already, from another import that failed and removed it.
            continue;
        }
        let diff = choose_media_id(req, engine.project())
            .map_err(DaemonError::from)
            .and_then(|media_id| {
                imported.media.id = media_id;
                let tx = add_media_transaction(&imported.media)?;
                Ok(engine.commit(tx, now_rfc3339())?)
            })
            .inspect_err(|_| discard_media_file(&dir, &imported))?;
        drop(lock);
        return Ok(describe(&dir, engine.project(), imported.media, diff));
    }
}

fn check_request(req: &ImportMediaRequest) -> Result<(), DaemonError> {
    if req.source_path.trim().is_empty() || req.source_path.contains('\0') {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must be a non-empty valid path",
        });
    }
    let source_path = PathBuf::from(&req.source_path);
    validate_no_traversal(&source_path)?;
    if !source_path.is_absolute() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must be an absolute path",
        });
    }
    if let Some(media_id) = &req.media_id {
        validate_identifier(media_id, "media_id")?;
    }
    if let Some(asset_name) = &req.asset_file_name {
        validate_asset_file_name(asset_name)?;
    }

    // Reject symlinks explicitly before reading or importing any image/video/audio source.
    let lstat = fs::symlink_metadata(&source_path).map_err(|source| {
        DaemonError::Media(MediaError::Io {
            path: source_path.clone(),
            source,
        })
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: source_path,
        }));
    }
    if !lstat.is_file() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must refer to a regular file",
        });
    }
    Ok(())
}

fn choose_media_id(req: &ImportMediaRequest, project: &Project) -> Result<String, EngineError> {
    match &req.media_id {
        Some(id) if project.media.contains_key(id) => Err(EngineError::DuplicateId {
            kind: "smart_media",
            id: id.clone(),
        }),
        Some(id) => Ok(id.clone()),
        None => Ok(derive_media_id(Path::new(&req.source_path), &project.media)),
    }
}

fn derive_media_id(source: &Path, existing: &BTreeMap<String, SmartMedia>) -> String {
    let raw_stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let sanitized: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = sanitized.trim_matches('-');
    let base = if slug.is_empty() {
        "media-asset".to_string()
    } else {
        format!("media-{slug}")
    };

    if !existing.contains_key(&base) {
        return base;
    }
    let mut suffix: u32 = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn copy_media_file(
    canonical_dir: &Path,
    req: &ImportMediaRequest,
    media_id: &str,
) -> Result<ImportedFile, DaemonError> {
    let options = ImportOptions {
        asset_file_name: req.asset_file_name.clone(),
        is_ai_generated: req.is_ai_generated,
    };
    Ok(import_media_file(
        canonical_dir,
        Path::new(&req.source_path),
        media_id,
        options,
    )?)
}

fn add_media_transaction(media: &SmartMedia) -> Result<Transaction, DaemonError> {
    Ok(Transaction::single(
        format!("Import smart media `{}`", media.id),
        Command::AddSmartMedia {
            media: media.clone(),
        },
    )?)
}

fn discard_media_file(canonical_dir: &Path, imported: &ImportedFile) {
    if imported.created_asset {
        rollback_imported_asset_file(
            canonical_dir,
            &canonical_dir.join(&imported.media.asset_path),
        );
    }
}

/// Removes an asset file that an import created, unless the saved Project uses it.
pub(crate) fn rollback_imported_asset_file(canonical_project: &Path, created_file: &Path) {
    let Ok((canon_proj, persisted)) = load_project_dir(canonical_project) else {
        return;
    };
    let Ok(canon_assets) = fs::canonicalize(canon_proj.join(ASSETS_DIR_NAME)) else {
        return;
    };
    let Ok(canon_created) = fs::canonicalize(created_file) else {
        return;
    };
    if !canon_created.starts_with(&canon_assets) {
        return;
    }
    let mut referenced = BTreeSet::new();
    for media in persisted.media.values() {
        if matches!(
            media.storage,
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
        ) {
            let candidate = canon_proj.join(&media.asset_path);
            referenced.insert(candidate.clone());
            if let Ok(canon) = fs::canonicalize(&candidate) {
                referenced.insert(canon);
            }
        }
    }
    let is_referenced = referenced.contains(created_file) || referenced.contains(&canon_created);
    if !is_referenced {
        let _ = fs::remove_file(&canon_created);
    }
}

fn describe(
    canonical_dir: &Path,
    project: &Project,
    media: SmartMedia,
    diff: DocumentDiff,
) -> ImportMediaResponse {
    let font = imported_font(canonical_dir, project, &media);
    ImportMediaResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        media,
        missing_media: inspect_missing_media(canonical_dir, project).unwrap_or_default(),
        base_revision: diff.base_revision,
        revision: diff.revision,
        diff,
        font_usage: font.as_ref().map(|font| font.usage),
        font_replaces: font
            .as_ref()
            .map_or_else(Vec::new, |font| font.replaces.clone()),
        font_family: font.map(|font| font.family_name),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use zonda_doc::init_project_in_dir;

    use super::*;

    fn write_image(path: &Path, shade: u8) {
        let mut bytes = vec![0u8; 14 + 40 + 4];
        bytes[..2].copy_from_slice(b"BM");
        bytes[2..6].copy_from_slice(&58u32.to_le_bytes());
        bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
        bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
        bytes[18..22].copy_from_slice(&1u32.to_le_bytes());
        bytes[22..26].copy_from_slice(&1u32.to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&24u16.to_le_bytes());
        bytes[54] = shade;
        fs::write(path, bytes).expect("write image");
    }

    fn setup() -> (TempDir, PathBuf, ImportMediaRequest) {
        let tmp = TempDir::new().expect("tempdir");
        let (dir, _) =
            init_project_in_dir(&tmp.path().join("proj"), "Import", "2026-12-22T10:00:00Z")
                .expect("init");
        let source = tmp.path().join("shot.bmp");
        write_image(&source, 1);
        let req = ImportMediaRequest {
            project_dir: dir.to_string_lossy().into_owned(),
            source_path: source.to_string_lossy().into_owned(),
            media_id: None,
            asset_file_name: None,
            is_ai_generated: false,
        };
        (tmp, dir, req)
    }

    #[test]
    fn discarding_a_file_removes_only_what_the_import_created_and_nobody_uses() {
        let (_tmp, dir, req) = setup();
        let created = copy_media_file(&dir, &req, "a").expect("copy");
        let shared = copy_media_file(&dir, &req, "b").expect("copy again");
        assert!(created.created_asset && !shared.created_asset);
        let file = dir.join(&created.media.asset_path);

        discard_media_file(&dir, &shared);
        assert!(file.is_file(), "the other import still needs the file");
        discard_media_file(&dir, &created);
        assert!(!file.exists());

        let used = import_media(&req).expect("import");
        let file = dir.join(&used.media.asset_path);
        rollback_imported_asset_file(&dir, &file);
        assert!(file.is_file(), "the saved Project uses the file");
    }

    #[test]
    fn ids_are_not_cut_and_count_up() {
        let stem = "a".repeat(100);
        let source = PathBuf::from(format!("/x/{stem}.png"));
        let (_tmp, _dir, req) = setup();
        let mut existing = BTreeMap::new();
        let id = derive_media_id(&source, &existing);
        assert_eq!(id, format!("media-{stem}"));
        let media = import_media(&req).expect("import").media;
        existing.insert(id.clone(), media.clone());
        existing.insert(format!("{id}-2"), media);
        assert_eq!(derive_media_id(&source, &existing), format!("{id}-3"));
        let unnamed = derive_media_id(Path::new("/x/---.png"), &existing);
        assert_eq!(unnamed, "media-asset");
    }
}
