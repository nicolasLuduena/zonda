//! Imports a media file into a Project, for the daemon and for `zonda import` without a daemon.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, ImportedFile, MediaStorage, Project, SmartMedia,
    inspect_missing_media, load_project_dir, sha256_file, validate_asset_file_name,
    validate_identifier, validate_no_traversal,
};
use zonda_engine::{EngineError, ProjectEngine, SnapshotMetadata};
use zonda_media::{ImportOptions, MediaError, import_media_file};
use zonda_proto::{Command, DocumentDiff, Transaction};
use zonda_render::imported_font;

use crate::error::DaemonError;
use crate::protocol::{ImportMediaRequest, ImportMediaResponse};
use crate::server::AppState;
use crate::time::now_rfc3339;
use crate::tx_commit::{pre_turn_snapshot_label, record_turn_mutation_and_broadcast};

/// Imports through the session of a running daemon and tells its clients.
pub(crate) async fn import_media_in_state(
    state: &AppState,
    req: ImportMediaRequest,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<ImportMediaResponse, DaemonError> {
    let (state, turn_context) = (state.clone(), turn_context.cloned());
    // A task of its own goes on when the client hangs up, so clients always hear of a commit.
    tokio::spawn(async move { import_and_tell_clients(&state, req, turn_context.as_ref()).await })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("media import task failed: {err}"),
        })?
}

async fn import_and_tell_clients(
    state: &AppState,
    req: ImportMediaRequest,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<ImportMediaResponse, DaemonError> {
    check_request(&req)?;
    let (canonical_dir, session_lock) = state.get_or_open_session(&req.project_dir).await?;
    let mut session = session_lock.lock_owned().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let media_id = choose_media_id(&req, session.engine.project())?;
    let pre_label = pre_turn_snapshot_label(state, &canonical_dir, turn_context).await;
    let worker_state = state.clone();
    let dir = canonical_dir.clone();
    let (session, media, diff, pre_snapshot) = tokio::task::spawn_blocking(move || {
        let mut imported = copy_media_file(&dir, &req, &media_id)?;
        let lock = worker_state.lock_session_for_edit(&dir, &mut session)?;
        let engine = &mut session.engine;
        let (diff, pre_snapshot) =
            commit_media_file(engine, &dir, &req, &mut imported, pre_label.as_deref())?;
        drop(lock);
        let _ = session.refresh_hashes();
        Ok::<_, DaemonError>((session, imported.media, diff, pre_snapshot))
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("media import task failed: {err}"),
    })??;
    record_turn_mutation_and_broadcast(
        state,
        &canonical_dir,
        &diff,
        pre_snapshot.map(|meta| meta.snapshot_id),
        turn_context,
    )
    .await;
    let project = session.engine.project().clone();
    drop(session);

    tokio::task::spawn_blocking(move || describe(&canonical_dir, &project, media, diff))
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
    let media_id = choose_media_id(req, engine.project())?;
    let mut imported = copy_media_file(&dir, req, &media_id)?;
    let lock = engine.lock_for_edit()?;
    let (diff, _) = commit_media_file(&mut engine, &dir, req, &mut imported, None)?;
    drop(lock);
    Ok(describe(&dir, engine.project(), imported.media, diff))
}

/// Adds a copied file to the Project, or removes it again. Copying can take long, so it happens
/// without the lock that the caller holds here, and others may have edited the Project meanwhile.
/// Without the lock the file stays, because another import may be about to use it.
fn commit_media_file(
    engine: &mut ProjectEngine,
    canonical_dir: &Path,
    req: &ImportMediaRequest,
    imported: &mut ImportedFile,
    pre_snapshot_label: Option<&str>,
) -> Result<(DocumentDiff, Option<SnapshotMetadata>), DaemonError> {
    let committed = (|| {
        let media_id = choose_media_id(req, engine.project())?;
        if !imported.created_asset && imported.media.storage != MediaStorage::PathReference {
            // The file was there already. If it came from another import that failed, it is gone by
            // now, and a third one may have taken its name.
            let file = canonical_dir.join(&imported.media.asset_path);
            if !sha256_file(&file).is_ok_and(|sha256| sha256 == imported.media.sha256) {
                *imported = copy_media_file(canonical_dir, req, &media_id)?;
            }
        }
        imported.media.id = media_id;
        let tx = add_media_transaction(&imported.media)?;
        Ok(engine.commit_with_pre_snapshot(tx, now_rfc3339(), pre_snapshot_label)?)
    })();
    committed.inspect_err(|_| discard_media_file(canonical_dir, imported))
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
    use std::time::Duration;

    use tempfile::TempDir;
    use zonda_doc::{INTERNALS_DIR_NAME, init_project_in_dir};
    use zonda_engine::PROJECT_LOCK_FILE_NAME;

    use super::*;
    use crate::protocol::WsServerMessage;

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
    fn a_shared_file_that_is_gone_or_replaced_is_copied_again() {
        let (_tmp, dir, req) = setup();
        for replacement in [None, Some(b"another file".as_slice())] {
            let first = copy_media_file(&dir, &req, "first").expect("copy");
            let mut second = copy_media_file(&dir, &req, "second").expect("copy again");
            assert!(!second.created_asset);
            discard_media_file(&dir, &first);
            if let Some(bytes) = replacement {
                fs::write(dir.join(&first.media.asset_path), bytes).expect("replace");
            }

            let mut engine = ProjectEngine::open(&dir).expect("open");
            let _lock = engine.lock_for_edit().expect("lock");
            commit_media_file(&mut engine, &dir, &req, &mut second, None).expect("import");
            let file = dir.join(&second.media.asset_path);
            assert_eq!(sha256_file(&file).expect("read"), second.media.sha256);
            engine.undo().expect("undo");
            fs::remove_file(file).expect("clean up");
        }
    }

    #[test]
    fn a_failed_import_removes_its_file() {
        let (_tmp, dir, mut req) = setup();
        req.media_id = Some("taken".to_string());
        let mut late = copy_media_file(&dir, &req, "taken").expect("copy");
        let file = dir.join(&late.media.asset_path);
        let mut engine = ProjectEngine::open(&dir).expect("open");
        let mut other = late.media.clone();
        other.asset_path = "assets/other.bmp".to_string();
        fs::copy(&file, dir.join(&other.asset_path)).expect("copy");
        engine
            .commit(add_media_transaction(&other).expect("tx"), now_rfc3339())
            .expect("another import takes the ID");
        commit_media_file(&mut engine, &dir, &req, &mut late, None).expect_err("ID is taken");
        assert!(!file.exists());
    }

    fn daemon_state(tmp: &TempDir) -> AppState {
        AppState::new_for_test(tmp.path().join("cfg"), tmp.path().join("projects"))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clients_hear_of_an_import_whose_client_hung_up() {
        let (tmp, dir, req) = setup();
        let state = daemon_state(&tmp);
        let mut messages = state.ws_tx.subscribe();
        state
            .get_or_open_session(&req.project_dir)
            .await
            .expect("open");
        let mut outside = ProjectEngine::open(&dir).expect("open");
        let lock = outside.lock_for_edit().expect("lock");
        let request = tokio::spawn({
            let state = state.clone();
            async move { import_media_in_state(&state, req, None).await }
        });
        while !dir.join("assets/shot.bmp").exists() {
            assert!(!request.is_finished(), "waits for the lock");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // The file is copied, and the edit waits for the lock.
        request.abort();
        assert!(request.await.expect_err("aborted").is_cancelled());
        drop(lock);

        let message = tokio::time::timeout(Duration::from_secs(60), messages.recv())
            .await
            .expect("clients are told")
            .expect("message");
        assert!(
            matches!(message, WsServerMessage::Diff { revision: 1, .. }),
            "{message:?}"
        );
        outside.reload().expect("reload");
        assert_eq!(outside.project().media.len(), 1);
    }

    #[tokio::test]
    async fn an_import_that_gets_no_lock_leaves_its_file() {
        let (tmp, dir, req) = setup();
        let state = daemon_state(&tmp);
        state
            .get_or_open_session(&req.project_dir)
            .await
            .expect("open");
        let lock_file = dir.join(INTERNALS_DIR_NAME).join(PROJECT_LOCK_FILE_NAME);
        fs::create_dir(&lock_file).expect("something else in its place");
        import_media_in_state(&state, req.clone(), None)
            .await
            .expect_err("no lock");
        // Another import can have found the file and be about to use it.
        assert!(dir.join("assets/shot.bmp").is_file());

        fs::remove_dir(&lock_file).expect("remove");
        import_media_in_state(&state, req, None)
            .await
            .expect("import");
        assert_eq!(fs::read_dir(dir.join("assets")).expect("assets").count(), 1);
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
