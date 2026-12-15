use std::path::{Path, PathBuf};

use zonda_doc::{
    DocError, ParseLimits, Project, load_project_dir_with_limits, save_project_dir,
    validate_json_depth,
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
        let PersistedHistory {
            schema_version: _,
            revision,
            undo_stack,
            redo_stack,
        } = history;
        let bus = CommandBus::from_parts(project, revision, undo_stack, redo_stack)?;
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

    /// Atomically commits `tx` and persists `zonda.json` and `.zonda/undo_history.json`.
    pub fn commit(
        &mut self,
        tx: Transaction,
        timestamp: impl Into<String>,
    ) -> Result<DocumentDiff, EngineError> {
        let mut staged = self.bus.clone();
        let diff = staged.commit(tx, timestamp)?;
        self.persist_and_swap(staged, 1)?;
        Ok(diff)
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

    /// Captures a compressed Time Travel Snapshot of the current Project state in `.zonda/history.db`.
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
    /// Reverts `zonda.json` to the exact captured document state while advancing `revision`
    /// and leaving `assets/` and external source media untouched.
    pub fn restore_snapshot(&mut self, snapshot_id: &str) -> Result<DocumentDiff, EngineError> {
        let (meta, captured_project) =
            SnapshotStore::load_snapshot(&self.project_dir, snapshot_id, self.limits)?;
        let restored_updated_at = captured_project.updated_at.clone();
        let tx_label = format!("Restore snapshot {} ({})", meta.snapshot_id, meta.label);
        let tx = Transaction::single(
            tx_label,
            Command::RestoreDocument {
                document: Box::new(captured_project),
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

        // Pre-verify .zonda/ and undo_history.json boundaries before mutating zonda.json on disk.
        let _ = verify_history_write_target(&self.project_dir)?;

        let _ = save_project_dir(&self.project_dir, staged.project())?;
        if let Err(err) = save_history_file(&self.project_dir, &history_json) {
            // Best-effort restore of previous zonda.json if persisting undo history fails.
            let _ = save_project_dir(&self.project_dir, self.bus.project());
            return Err(err);
        }

        self.bus = staged;
        Ok(())
    }
}
