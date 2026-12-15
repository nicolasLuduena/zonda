use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use zonda_doc::{
    DocError, ParseLimits, Project, load_project_dir_with_limits, read_copy_doc, read_copy_docs,
    remove_copy_doc_file, resolve_copy_doc_path, save_project_dir, validate_copy_doc_sync_targets,
    validate_json_depth, write_copy_doc_atomic,
};
use zonda_proto::{Command, DocumentDiff, Transaction};

use crate::bus::CommandBus;
use crate::error::EngineError;
use crate::history::{
    PersistedHistory, PersistedHistoryRef, estimated_undo_entry_json_bytes, load_history_file,
    save_history_file, verify_history_write_target,
};
use crate::snapshots::{SnapshotKind, SnapshotMetadata, SnapshotStore};

/// Disk-backed transactional engine over a local Zonda Project folder.
///
/// Atomically updates `zonda.json` and gitignored `.zonda/undo_history.json` on committed
/// Transactions, Undo, and Redo, leaving on-disk files untouched on any error.
#[derive(Debug, Clone)]
pub struct ProjectEngine {
    project_dir: PathBuf,
    limits: ParseLimits,
    bus: CommandBus,
}

impl ProjectEngine {
    /// Opens an existing Zonda Project folder using [`ParseLimits::default`].
    pub fn open(project_dir: &Path) -> Result<Self, EngineError> {
        Self::open_with_limits(project_dir, ParseLimits::default())
    }

    /// Opens an existing Zonda Project folder with explicit pre-decode [`ParseLimits`].
    pub fn open_with_limits(project_dir: &Path, limits: ParseLimits) -> Result<Self, EngineError> {
        let (canonical_dir, project) = load_project_dir_with_limits(project_dir, limits)?;
        let history = load_history_file(&canonical_dir, limits)?;
        let copy_docs = load_project_copy_docs(&canonical_dir, &project)?;
        let PersistedHistory {
            schema_version: _,
            revision,
            undo_stack,
            redo_stack,
        } = history;
        let bus = CommandBus::from_parts_with_copy_docs(
            project, copy_docs, revision, undo_stack, redo_stack,
        )?;
        Ok(Self {
            project_dir: canonical_dir,
            limits,
            bus,
        })
    }

    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    pub fn project(&self) -> &Project {
        self.bus.project()
    }

    pub fn copy_docs(&self) -> &BTreeMap<String, String> {
        self.bus.copy_docs()
    }

    pub fn copy_doc_content(&self, path: &str) -> Option<&str> {
        self.bus.copy_doc_content(path)
    }
    pub fn revision(&self) -> u64 {
        self.bus.revision()
    }

    pub fn can_undo(&self) -> bool {
        self.bus.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.bus.can_redo()
    }

    pub fn undo_len(&self) -> usize {
        self.bus.undo_len()
    }

    pub fn redo_len(&self) -> usize {
        self.bus.redo_len()
    }

    /// Atomically commits `tx` and persists `zonda.json`, `docs/*.md`, and `.zonda/undo_history.json`.
    pub fn commit(
        &mut self,
        tx: Transaction,
        timestamp: impl Into<String>,
    ) -> Result<DocumentDiff, EngineError> {
        let (diff, _) = self.commit_with_pre_snapshot(tx, timestamp, None)?;
        Ok(diff)
    }

    /// Validates and stages `tx` in memory first; if `pre_snapshot_label` is `Some(label)`,
    /// captures an automatic pre-mutation `.zonda/history.db` Time Travel Snapshot BEFORE writing
    /// the mutated state to disk, ensuring failed transactions never create spurious snapshots.
    pub fn commit_with_pre_snapshot(
        &mut self,
        tx: Transaction,
        timestamp: impl Into<String>,
        pre_snapshot_label: Option<&str>,
    ) -> Result<(DocumentDiff, Option<SnapshotMetadata>), EngineError> {
        let ts = timestamp.into();
        let mut staged = self.bus.clone();
        let diff = staged.commit(tx, ts.clone())?;
        if staged.copy_docs() != self.bus.copy_docs() {
            preflight_copy_doc_targets(
                &self.project_dir,
                self.bus.copy_docs(),
                staged.copy_docs(),
            )?;
        }
        let pre_snap = match pre_snapshot_label {
            Some(label) => Some(SnapshotStore::create_snapshot(
                &self.project_dir,
                self.bus.project(),
                self.bus.copy_docs(),
                self.bus.revision(),
                label,
                SnapshotKind::Auto,
                &ts,
                self.limits,
            )?),
            None => None,
        };
        self.persist_and_swap(staged, 1)?;
        Ok((diff, pre_snap))
    }

    /// Atomically undoes the latest committed Transaction and persists `zonda.json` and history.
    pub fn undo(&mut self) -> Result<DocumentDiff, EngineError> {
        let mut staged = self.bus.clone();
        let diff = staged.undo()?;
        self.persist_and_swap(staged, 0)?;
        Ok(diff)
    }

    /// Atomically redoes the latest undone Transaction and persists `zonda.json` and history.
    pub fn redo(&mut self) -> Result<DocumentDiff, EngineError> {
        let mut staged = self.bus.clone();
        let diff = staged.redo()?;
        self.persist_and_swap(staged, 1)?;
        Ok(diff)
    }

    /// Captures a compressed Time Travel Snapshot of the current Project and Copy Docs state in `.zonda/history.db`.
    pub fn create_snapshot(
        &mut self,
        label: impl Into<String>,
        kind: SnapshotKind,
        timestamp: impl Into<String>,
    ) -> Result<SnapshotMetadata, EngineError> {
        let label_str = label.into();
        let ts = timestamp.into();
        SnapshotStore::create_snapshot(
            &self.project_dir,
            self.bus.project(),
            self.bus.copy_docs(),
            self.bus.revision(),
            &label_str,
            kind,
            &ts,
            self.limits,
        )
    }

    /// Captures a user-named Time Travel Snapshot in `.zonda/history.db`.
    pub fn create_named_snapshot(
        &mut self,
        label: impl Into<String>,
        timestamp: impl Into<String>,
    ) -> Result<SnapshotMetadata, EngineError> {
        self.create_snapshot(label, SnapshotKind::Named, timestamp)
    }

    /// Captures an auto-labeled Time Travel Snapshot in `.zonda/history.db`.
    /// When `label` is `None`, generates a deterministic label recording the current revision.
    pub fn create_auto_snapshot(
        &mut self,
        label: Option<&str>,
        timestamp: impl Into<String>,
    ) -> Result<SnapshotMetadata, EngineError> {
        let resolved_label = match label {
            Some(custom) => custom.to_string(),
            None => format!("Auto checkpoint (rev {})", self.bus.revision()),
        };
        self.create_snapshot(resolved_label, SnapshotKind::Auto, timestamp)
    }

    /// Lists all persisted Time Travel Snapshots in `.zonda/history.db`, newest first.
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotMetadata>, EngineError> {
        SnapshotStore::list_snapshots(&self.project_dir)
    }

    /// Returns metadata for a single Time Travel Snapshot by ID.
    pub fn get_snapshot(&self, snapshot_id: &str) -> Result<SnapshotMetadata, EngineError> {
        SnapshotStore::get_snapshot(&self.project_dir, snapshot_id)
    }

    /// Restores a Time Travel Snapshot as a single atomic, undoable [`Transaction`].
    ///
    /// Reverts `zonda.json` and all captured `docs/*.md` Copy Docs to the exact checkpoint state
    /// while advancing `revision` and leaving `assets/` and external source media untouched.
    pub fn restore_snapshot(&mut self, snapshot_id: &str) -> Result<DocumentDiff, EngineError> {
        let (meta, captured_project, captured_copy_docs) =
            SnapshotStore::load_snapshot(&self.project_dir, snapshot_id, self.limits)?;
        let restored_updated_at = captured_project.updated_at.clone();
        let tx_label = format!("Restore snapshot {} ({})", meta.snapshot_id, meta.label);
        let tx = Transaction::single(
            tx_label,
            Command::RestoreDocument {
                document: Box::new(captured_project),
                copy_docs: captured_copy_docs,
            },
        )?;
        self.commit(tx, restored_updated_at)
    }

    fn persist_and_swap(
        &mut self,
        mut staged: CommandBus,
        min_undo_entries: usize,
    ) -> Result<(), EngineError> {
        // Validate and serialize both payloads completely in memory before touching disk,
        // enforcing the same ParseLimits that open_with_limits enforces on reload.
        let project_json = staged.project().to_json_pretty()?;
        if project_json.len() > self.limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: project_json.len() as u64,
                max: self.limits.max_bytes,
            }));
        }
        validate_json_depth(project_json.as_bytes(), self.limits.max_depth)?;

        let history_json = loop {
            let rendered = PersistedHistoryRef::new(
                staged.revision(),
                staged.undo_stack(),
                staged.redo_stack(),
            )?
            .to_json_pretty()?;
            if rendered.len() <= self.limits.max_bytes {
                validate_json_depth(rendered.as_bytes(), self.limits.max_depth)?;
                break rendered;
            }
            let evictable_len = staged.undo_stack().len().saturating_sub(min_undo_entries);
            if evictable_len == 0 {
                return Err(EngineError::Doc(DocError::FileTooLarge {
                    actual: rendered.len() as u64,
                    max: self.limits.max_bytes,
                }));
            }

            let overflow = rendered.len().saturating_sub(self.limits.max_bytes);
            let mut reclaimed: usize = 0;
            let mut drop_count: usize = 0;
            for entry in staged.undo_stack().iter().take(evictable_len) {
                reclaimed = reclaimed.saturating_add(estimated_undo_entry_json_bytes(entry)?);
                drop_count = drop_count.saturating_add(1);
                if reclaimed >= overflow {
                    break;
                }
            }
            let dropped = staged.drop_oldest_undo_entries(drop_count.max(1).min(evictable_len));
            if dropped == 0 {
                return Err(EngineError::Doc(DocError::FileTooLarge {
                    actual: rendered.len() as u64,
                    max: self.limits.max_bytes,
                }));
            }
        };

        // Pre-verify .zonda/undo_history.json and Copy Doc write boundaries before mutating disk.
        let _ = verify_history_write_target(&self.project_dir)?;
        let prev_copy_docs = self.bus.copy_docs();
        let next_copy_docs = staged.copy_docs();
        if prev_copy_docs != next_copy_docs {
            preflight_copy_doc_targets(&self.project_dir, prev_copy_docs, next_copy_docs)?;
        }

        let to_write: Vec<(&str, &str)> = next_copy_docs
            .iter()
            .filter_map(|(path, content)| match prev_copy_docs.get(path) {
                Some(prev) if prev == content => None,
                _ => Some((path.as_str(), content.as_str())),
            })
            .collect();
        let to_remove: Vec<&str> = prev_copy_docs
            .keys()
            .filter(|path| !next_copy_docs.contains_key(path.as_str()))
            .map(String::as_str)
            .collect();

        for path in &to_remove {
            let _ = resolve_copy_doc_path(&self.project_dir, path)?;
        }

        // Write changed/created Copy Docs atomically first, recording backups for rollback.
        let mut written_backups: Vec<(String, Option<String>)> = Vec::with_capacity(to_write.len());
        for (path, content) in &to_write {
            let prior_content = prev_copy_docs.get(*path).cloned();
            if let Err(err) = write_copy_doc_atomic(&self.project_dir, path, content) {
                rollback_copy_doc_writes(&self.project_dir, &written_backups);
                return Err(EngineError::Doc(err));
            }
            written_backups.push(((*path).to_string(), prior_content));
        }

        if let Err(err) = save_project_dir(&self.project_dir, staged.project()) {
            rollback_copy_doc_writes(&self.project_dir, &written_backups);
            return Err(EngineError::Doc(err));
        }

        if let Err(err) = save_history_file(&self.project_dir, &history_json) {
            // Best-effort restore of previous zonda.json and Copy Docs if persisting undo history fails.
            let _ = save_project_dir(&self.project_dir, self.bus.project());
            rollback_copy_doc_writes(&self.project_dir, &written_backups);
            return Err(err);
        }

        let mut removed_paths: Vec<String> = Vec::with_capacity(to_remove.len());
        for path in &to_remove {
            if let Err(err) = remove_copy_doc_file(&self.project_dir, path) {
                for removed in &removed_paths {
                    if let Some(prev) = prev_copy_docs.get(removed) {
                        let _ = write_copy_doc_atomic(&self.project_dir, removed, prev);
                    }
                }
                let _ = save_project_dir(&self.project_dir, self.bus.project());
                if let Ok(prev_hist) = PersistedHistoryRef::new(
                    self.bus.revision(),
                    self.bus.undo_stack(),
                    self.bus.redo_stack(),
                )
                .and_then(|h| h.to_json_pretty())
                {
                    let _ = save_history_file(&self.project_dir, &prev_hist);
                }
                rollback_copy_doc_writes(&self.project_dir, &written_backups);
                return Err(EngineError::Doc(err));
            }
            removed_paths.push((*path).to_string());
        }

        self.bus = staged;
        Ok(())
    }
}

fn preflight_copy_doc_targets(
    project_dir: &Path,
    prev_copy_docs: &BTreeMap<String, String>,
    next_copy_docs: &BTreeMap<String, String>,
) -> Result<(), EngineError> {
    for path in next_copy_docs.keys() {
        let resolved = resolve_copy_doc_path(project_dir, path)?;
        if !prev_copy_docs.contains_key(path) {
            // Never overwrite an unattached/skipped file already occupying this path on disk:
            // committing would replace it and a later undo would permanently delete it.
            match std::fs::symlink_metadata(&resolved) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(EngineError::Doc(DocError::PathTraversal { path: resolved }));
                    }
                    return Err(EngineError::DuplicateId {
                        kind: "copy_doc_path",
                        id: path.clone(),
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(EngineError::Doc(DocError::Io {
                        path: resolved,
                        source,
                    }));
                }
            }
        }
    }
    validate_copy_doc_sync_targets(project_dir, prev_copy_docs, next_copy_docs)?;
    Ok(())
}

fn load_project_copy_docs(
    canonical_dir: &Path,
    project: &Project,
) -> Result<BTreeMap<String, String>, EngineError> {
    let mut map = read_copy_docs(canonical_dir)?;
    for deliverable in project.deliverables.values() {
        for doc in &deliverable.copy_docs {
            let content = read_copy_doc(canonical_dir, &doc.path)?;
            map.insert(doc.path.clone(), content);
        }
    }
    Ok(map)
}

fn rollback_copy_doc_writes(project_dir: &Path, backups: &[(String, Option<String>)]) {
    for (path, prior) in backups.iter().rev() {
        match prior {
            Some(prev_content) => {
                let _ = write_copy_doc_atomic(project_dir, path, prev_content);
            }
            None => {
                let _ = remove_copy_doc_file(project_dir, path);
            }
        }
    }
}
