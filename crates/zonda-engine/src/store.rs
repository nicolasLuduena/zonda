use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use zonda_doc::{
    DocError, MAX_TRANSCRIPT_BYTES, ParseLimits, Project, TRANSCRIPTS_DIR_NAME, TranscriptAsset,
    TranscriptDocument, load_project_dir_with_limits, load_transcript_asset_with_limits,
    read_bounded_file, read_copy_doc, read_copy_docs, remove_copy_doc_file, resolve_copy_doc_path,
    resolve_project_asset_path, save_project_dir, save_transcript_asset, sha256_bytes,
    validate_copy_doc_sync_targets, validate_json_depth, validate_relative_transcript_asset_path,
    verify_existing_child_within_root, write_atomic, write_copy_doc_atomic,
};
use zonda_proto::{Command, DiffOp, DocumentDiff, Transaction};

use crate::bus::CommandBus;
use crate::error::EngineError;
use crate::history::{
    PersistedHistory, PersistedHistoryRef, estimated_undo_entry_json_bytes, load_history_file,
    save_history_file, verify_history_write_target,
};
use crate::snapshots::{LoadedSnapshot, SnapshotKind, SnapshotMetadata, SnapshotStore};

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
        let transcript_docs = load_project_transcript_docs(&canonical_dir, &project, limits)?;
        let PersistedHistory {
            schema_version: _,
            revision,
            undo_stack,
            redo_stack,
        } = history;
        let bus = CommandBus::from_parts_with_assets(
            project,
            copy_docs,
            transcript_docs,
            revision,
            undo_stack,
            redo_stack,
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

    pub fn transcript_docs(&self) -> &BTreeMap<String, TranscriptDocument> {
        self.bus.transcript_docs()
    }

    pub fn transcript_doc(&self, id: &str) -> Option<&TranscriptDocument> {
        self.bus.transcript_doc(id)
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
        preload_transcripts_for_tx(&self.project_dir, &mut staged, &tx, self.limits)?;
        let diff = staged.commit(tx, ts.clone())?;
        if staged.copy_docs() != self.bus.copy_docs() {
            preflight_copy_doc_targets(
                &self.project_dir,
                self.bus.copy_docs(),
                staged.copy_docs(),
            )?;
        }
        let pre_snap = match pre_snapshot_label {
            Some(label) => {
                let snapshot_transcript_docs = collect_snapshot_transcript_docs(
                    &self.project_dir,
                    self.bus.project(),
                    self.bus.transcript_docs(),
                    self.limits,
                )?;
                Some(SnapshotStore::create_snapshot(
                    &self.project_dir,
                    self.bus.project(),
                    self.bus.copy_docs(),
                    &snapshot_transcript_docs,
                    self.bus.revision(),
                    label,
                    SnapshotKind::Auto,
                    &ts,
                    self.limits,
                )?)
            }
            None => None,
        };
        self.persist_and_swap(staged, 1, &[], false)?;
        Ok((diff, pre_snap))
    }

    /// Atomically undoes the latest committed Transaction and persists `zonda.json` and history.
    pub fn undo(&mut self) -> Result<DocumentDiff, EngineError> {
        let mut staged = self.bus.clone();
        let (diff, extra_transcript_restores) = staged.undo_with_removed_transcript_restores()?;
        self.persist_and_swap(staged, 0, &extra_transcript_restores, false)?;
        Ok(diff)
    }

    /// Atomically redoes the latest undone Transaction and persists `zonda.json` and history.
    pub fn redo(&mut self) -> Result<DocumentDiff, EngineError> {
        let mut staged = self.bus.clone();
        if let Some(entry) = staged.redo_stack().last().cloned() {
            preload_transcripts_for_redo(
                &self.project_dir,
                &mut staged,
                &entry.forward_ops,
                self.limits,
            )?;
        }
        let diff = staged.redo()?;
        self.persist_and_swap(staged, 1, &[], false)?;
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
        let snapshot_transcript_docs = collect_snapshot_transcript_docs(
            &self.project_dir,
            self.bus.project(),
            self.bus.transcript_docs(),
            self.limits,
        )?;
        SnapshotStore::create_snapshot(
            &self.project_dir,
            self.bus.project(),
            self.bus.copy_docs(),
            &snapshot_transcript_docs,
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

    /// Loads, verifies, decompresses, and validates a Time Travel Snapshot read-only from
    /// `.zonda/history.db` without altering `zonda.json`, active revision, or undo/redo stacks.
    pub fn load_snapshot(&self, snapshot_id: &str) -> Result<LoadedSnapshot, EngineError> {
        let (metadata, project, copy_docs, transcript_docs) =
            SnapshotStore::load_snapshot(&self.project_dir, snapshot_id, self.limits)?;
        Ok(LoadedSnapshot {
            metadata,
            project,
            copy_docs,
            transcript_docs,
        })
    }

    /// Restores a Time Travel Snapshot as a single atomic, undoable [`Transaction`].
    ///
    /// Reverts `zonda.json`, all captured `docs/*.md` Copy Docs, and all captured
    /// `assets/transcripts/*.json` transcript documents to the exact checkpoint state
    /// while advancing `revision` and leaving media assets and external source files untouched.
    pub fn restore_snapshot(&mut self, snapshot_id: &str) -> Result<DocumentDiff, EngineError> {
        let (meta, captured_project, captured_copy_docs, captured_transcript_docs) =
            SnapshotStore::load_snapshot(&self.project_dir, snapshot_id, self.limits)?;
        let restored_updated_at = captured_project.updated_at.clone();
        let tx_label = format!("Restore snapshot {} ({})", meta.snapshot_id, meta.label);

        let current_transcripts = self.bus.transcript_docs();
        let captured_transcript_assets = captured_project.transcripts.clone();
        let mut commands = Vec::with_capacity(2);
        commands.push(Command::RestoreDocument {
            document: Box::new(captured_project),
            copy_docs: captured_copy_docs,
        });

        let mut transcript_updates: BTreeMap<String, Option<Box<TranscriptDocument>>> =
            BTreeMap::new();
        for (id, captured_doc) in &captured_transcript_docs {
            if current_transcripts.get(id) != Some(captured_doc) {
                transcript_updates.insert(id.clone(), Some(Box::new(captured_doc.clone())));
            }
        }
        for (id, current_doc) in current_transcripts {
            if !captured_transcript_docs.contains_key(id) {
                let still_matches_restored_asset = captured_transcript_assets
                    .get(id)
                    .is_some_and(|asset| transcript_doc_matches_asset(current_doc, asset));
                if !still_matches_restored_asset {
                    transcript_updates.insert(id.clone(), None);
                }
            }
        }
        if !transcript_updates.is_empty() {
            commands.push(Command::RestoreTranscriptDocs {
                transcripts: transcript_updates,
            });
        }

        let tx = Transaction::new(tx_label, commands)?;
        let mut staged = self.bus.clone();
        let diff = staged.commit(tx, restored_updated_at)?;
        if staged.copy_docs() != self.bus.copy_docs() {
            preflight_copy_doc_targets(
                &self.project_dir,
                self.bus.copy_docs(),
                staged.copy_docs(),
            )?;
        }
        self.persist_and_swap(staged, 1, &[], true)?;
        Ok(diff)
    }

    fn persist_and_swap(
        &mut self,
        mut staged: CommandBus,
        min_undo_entries: usize,
        extra_transcript_restores: &[(String, TranscriptDocument)],
        verify_all_transcript_files: bool,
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

        // Preflight changed TranscriptDocuments before mutating any file on disk.
        let transcript_updates = collect_changed_transcript_writes(
            &self.project_dir,
            self.bus.transcript_docs(),
            staged.project(),
            staged.transcript_docs(),
            extra_transcript_restores,
            verify_all_transcript_files,
            self.limits,
        )?;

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

        // Write changed TranscriptDocuments atomically inside `assets/transcripts/`, recording prior raw bytes for rollback.
        let mut written_transcript_backups: Vec<(String, Vec<u8>)> =
            Vec::with_capacity(transcript_updates.len());
        for update in &transcript_updates {
            if let Err(err) =
                save_transcript_asset(&self.project_dir, &update.next_doc, Some(&update.file_name))
            {
                rollback_transcript_writes(&self.project_dir, &written_transcript_backups);
                rollback_copy_doc_writes(&self.project_dir, &written_backups);
                return Err(EngineError::Doc(err));
            }
            if let Some(prev) = &update.prior_bytes {
                written_transcript_backups.push((update.file_name.clone(), prev.clone()));
            }
        }

        if let Err(err) = save_project_dir(&self.project_dir, staged.project()) {
            rollback_transcript_writes(&self.project_dir, &written_transcript_backups);
            rollback_copy_doc_writes(&self.project_dir, &written_backups);
            return Err(EngineError::Doc(err));
        }

        if let Err(err) = save_history_file(&self.project_dir, &history_json) {
            // Best-effort restore of previous zonda.json, transcripts, and Copy Docs if persisting undo history fails.
            let _ = save_project_dir(&self.project_dir, self.bus.project());
            rollback_transcript_writes(&self.project_dir, &written_transcript_backups);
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
                rollback_transcript_writes(&self.project_dir, &written_transcript_backups);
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

fn transcript_parse_limits(engine_limits: ParseLimits) -> ParseLimits {
    ParseLimits {
        max_bytes: engine_limits.max_bytes.min(MAX_TRANSCRIPT_BYTES),
        max_depth: engine_limits.max_depth,
    }
}

fn transcript_doc_matches_asset(doc: &TranscriptDocument, asset: &TranscriptAsset) -> bool {
    if doc.id != asset.id
        || doc.language != asset.language
        || doc.words.len() != asset.word_count as usize
        || doc.duration() != asset.duration
    {
        return false;
    }
    doc.to_json_pretty()
        .is_ok_and(|rendered| sha256_bytes(rendered.as_bytes()) == asset.sha256)
}

fn collect_snapshot_transcript_docs(
    canonical_dir: &Path,
    project: &Project,
    loaded_transcripts: &BTreeMap<String, TranscriptDocument>,
    engine_limits: ParseLimits,
) -> Result<BTreeMap<String, TranscriptDocument>, EngineError> {
    let mut snapshot_docs = loaded_transcripts.clone();
    let limits = transcript_parse_limits(engine_limits);
    for (id, asset) in &project.transcripts {
        if snapshot_docs.contains_key(id) {
            continue;
        }
        match load_transcript_asset_with_limits(canonical_dir, &asset.asset_path, limits) {
            Ok(doc) if transcript_doc_matches_asset(&doc, asset) => {
                snapshot_docs.insert(id.clone(), doc);
            }
            Ok(_) => {}
            Err(DocError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(EngineError::Doc(err)),
        }
    }
    Ok(snapshot_docs)
}

fn load_project_transcript_docs(
    canonical_dir: &Path,
    project: &Project,
    engine_limits: ParseLimits,
) -> Result<BTreeMap<String, TranscriptDocument>, EngineError> {
    let limits = transcript_parse_limits(engine_limits);
    let mut map = BTreeMap::new();
    for (id, asset) in &project.transcripts {
        match load_transcript_asset_with_limits(canonical_dir, &asset.asset_path, limits) {
            Ok(doc) => {
                // Skip stale or out-of-sync on-disk transcript files (e.g., after restoring a
                // legacy snapshot that had no captured transcript row) rather than failing open.
                if transcript_doc_matches_asset(&doc, asset) {
                    map.insert(id.clone(), doc);
                }
            }
            Err(err @ DocError::PathTraversal { .. }) => return Err(EngineError::Doc(err)),
            Err(_) => {
                // Keep project open and Time Travel Snapshot recovery available even if a
                // registered transcript file is missing or damaged on disk; transcript edits will
                // still surface the exact load/parse error when they require the file.
            }
        }
    }
    Ok(map)
}

fn preload_transcripts_for_redo(
    project_dir: &Path,
    staged: &mut CommandBus,
    forward_ops: &[DiffOp],
    engine_limits: ParseLimits,
) -> Result<(), EngineError> {
    let limits = transcript_parse_limits(engine_limits);
    let mut registered_assets: BTreeMap<String, TranscriptAsset> = BTreeMap::new();
    let mut cut_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for op in forward_ops {
        match op {
            DiffOp::TranscriptRegistered { transcript } => {
                registered_assets.insert(transcript.id.clone(), transcript.clone());
            }
            DiffOp::TranscriptCutApplied {
                composition_id: _,
                transcript_id,
                removed_ranges: _,
                transcript_removed_ranges: _,
                old_timeline_duration: _,
                new_timeline_duration: _,
                track_deltas: _,
                audio_track_deltas: _,
                timed_shape_transitions: _,
                old_transcript_asset: _,
                new_transcript_asset: _,
                removed_words: _,
                reverted: _,
            } => {
                cut_ids.insert(transcript_id.clone());
            }
            _ => {}
        }
    }

    for (id, asset) in registered_assets {
        if staged.transcript_docs().contains_key(&id) {
            continue;
        }
        let required_for_cut = cut_ids.contains(&id);
        match load_transcript_asset_with_limits(project_dir, &asset.asset_path, limits) {
            Ok(doc) if transcript_doc_matches_asset(&doc, &asset) => {
                staged.insert_loaded_transcript_doc(id, doc)?;
            }
            Ok(_) => {
                if required_for_cut {
                    return Err(EngineError::CorruptHistory {
                        reason: "on-disk transcript document diverged before redo replay",
                    });
                }
            }
            Err(DocError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound && !required_for_cut => {}
            Err(err) => return Err(EngineError::Doc(err)),
        }
    }

    Ok(())
}

fn preload_transcripts_for_tx(
    project_dir: &Path,
    staged: &mut CommandBus,
    tx: &Transaction,
    engine_limits: ParseLimits,
) -> Result<(), EngineError> {
    let limits = transcript_parse_limits(engine_limits);
    let mut pending_assets: BTreeMap<String, (TranscriptAsset, bool)> = BTreeMap::new();

    for cmd in &tx.commands {
        match cmd {
            Command::RegisterTranscript { transcript } => {
                if !staged.transcript_docs().contains_key(&transcript.id) {
                    pending_assets
                        .entry(transcript.id.clone())
                        .or_insert_with(|| (transcript.clone(), false));
                }
            }
            Command::TranscriptCut { transcript_id, .. } => {
                if !staged.transcript_docs().contains_key(transcript_id)
                    && let Some(asset) = staged.project().transcripts.get(transcript_id)
                {
                    pending_assets.insert(transcript_id.clone(), (asset.clone(), true));
                }
            }
            _ => {}
        }
    }

    for (id, (asset, require_match)) in pending_assets {
        match load_transcript_asset_with_limits(project_dir, &asset.asset_path, limits) {
            Ok(doc) => {
                if doc.id != id {
                    if require_match {
                        return Err(EngineError::InvalidTranscriptCut {
                            reason: "loaded transcript document id does not match TranscriptAsset.id",
                        });
                    }
                    continue;
                }
                if !transcript_doc_matches_asset(&doc, &asset) {
                    if require_match {
                        return Err(EngineError::InvalidTranscriptCut {
                            reason: "transcript document metadata diverged from registered TranscriptAsset",
                        });
                    }
                    continue;
                }
                staged.insert_loaded_transcript_doc(id, doc)?;
            }
            Err(DocError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                // Leave unloaded: RegisterTranscript without an on-disk file still succeeds, while
                // TranscriptCut will cleanly report transcript_document NotFound.
            }
            Err(err) => return Err(EngineError::Doc(err)),
        }
    }

    Ok(())
}

fn transcript_file_name_from_asset_path(asset_rel_path: &str) -> Result<String, EngineError> {
    let normalized = validate_relative_transcript_asset_path(asset_rel_path)?;
    let name = normalized
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(EngineError::InvalidTranscriptCut {
            reason: "invalid transcript asset_path file name",
        })?;
    Ok(name.to_string())
}

struct StagedTranscriptWrite {
    file_name: String,
    next_doc: TranscriptDocument,
    prior_bytes: Option<Vec<u8>>,
}

fn collect_changed_transcript_writes(
    project_dir: &Path,
    prev_transcripts: &BTreeMap<String, TranscriptDocument>,
    next_project: &Project,
    next_transcripts: &BTreeMap<String, TranscriptDocument>,
    extra_transcript_restores: &[(String, TranscriptDocument)],
    verify_all_transcript_files: bool,
    engine_limits: ParseLimits,
) -> Result<Vec<StagedTranscriptWrite>, EngineError> {
    let limits = transcript_parse_limits(engine_limits);
    let mut updates = Vec::new();
    let mut seen_files: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for (id, next_doc) in next_transcripts {
        let Some(asset) = next_project.transcripts.get(id) else {
            continue;
        };
        if !verify_all_transcript_files && prev_transcripts.get(id) == Some(next_doc) {
            continue;
        }
        let file_name = transcript_file_name_from_asset_path(&asset.asset_path)?;
        let next_json = next_doc.to_json_pretty()?;
        if next_json.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: next_json.len() as u64,
                max: limits.max_bytes,
            }));
        }

        // Check existing on-disk transcript file (if any): skip redundant writes when bytes match,
        // and capture prior raw bytes for atomic rollback (even if the existing file was damaged).
        let prior_bytes = match resolve_project_asset_path(project_dir, &asset.asset_path) {
            Ok(resolved) => match read_bounded_file(&resolved, limits) {
                Ok(existing_bytes) => {
                    if existing_bytes == next_json.as_bytes() {
                        continue;
                    }
                    Some(existing_bytes)
                }
                Err(DocError::FileTooLarge { .. }) if verify_all_transcript_files => None,
                Err(err) => return Err(EngineError::Doc(err)),
            },
            Err(DocError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                None
            }
            Err(err) => return Err(EngineError::Doc(err)),
        };

        seen_files.insert(file_name.clone());
        updates.push(StagedTranscriptWrite {
            file_name,
            next_doc: next_doc.clone(),
            prior_bytes,
        });
    }

    for (asset_path, restored_doc) in extra_transcript_restores {
        let file_name = transcript_file_name_from_asset_path(asset_path)?;
        if seen_files.contains(&file_name) {
            continue;
        }
        let next_json = restored_doc.to_json_pretty()?;
        if next_json.len() > limits.max_bytes {
            return Err(EngineError::Doc(DocError::FileTooLarge {
                actual: next_json.len() as u64,
                max: limits.max_bytes,
            }));
        }
        let prior_bytes = match resolve_project_asset_path(project_dir, asset_path) {
            Ok(resolved) => {
                let existing_bytes = read_bounded_file(&resolved, limits)?;
                if existing_bytes == next_json.as_bytes() {
                    continue;
                }
                Some(existing_bytes)
            }
            Err(DocError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                None
            }
            Err(err) => return Err(EngineError::Doc(err)),
        };
        seen_files.insert(file_name.clone());
        updates.push(StagedTranscriptWrite {
            file_name,
            next_doc: restored_doc.clone(),
            prior_bytes,
        });
    }

    Ok(updates)
}

fn rollback_transcript_writes(project_dir: &Path, backups: &[(String, Vec<u8>)]) {
    let Ok(Some(assets_dir)) = verify_existing_child_within_root(project_dir, "assets") else {
        return;
    };
    let Ok(Some(transcripts_dir)) =
        verify_existing_child_within_root(&assets_dir, TRANSCRIPTS_DIR_NAME)
    else {
        return;
    };
    for (file_name, prior_bytes) in backups.iter().rev() {
        let _ = write_atomic(&transcripts_dir, file_name, prior_bytes);
    }
}
