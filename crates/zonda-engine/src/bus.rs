use std::collections::{BTreeMap, BTreeSet};

use zonda_doc::{
    AudioClip, AudioTrack, Composition, CompositionKind, DEFAULT_MAX_JSON_DEPTH, DocError, Layer,
    LayerKind, MAX_AUDIO_CLIPS_PER_TRACK, MAX_AUDIO_GAIN, MAX_AUDIO_TRACKS,
    MAX_COPY_DOCS_PER_DELIVERABLE, MAX_COPY_DOCS_PER_PROJECT, MAX_STATIC_PAGES,
    MAX_TIMED_SHAPES_PER_COMPOSITION, MAX_VARIABLE_BINDINGS, MAX_VARIABLES, Page, Project,
    ShapeFill, ShapeGeometry, ShapeLayer, Timeline, TranscriptDocument, sha256_bytes,
    validate_copy_doc_content, validate_copy_doc_path, validate_ext_map, validate_label,
};
use zonda_proto::{
    Command, CompositionDimensions, DiffKind, DiffOp, DocumentDiff, PageDimensions,
    ShapeStrokeUpdate, Transaction, TranscriptDocDelta, VariableBindingUpdate,
};
use zonda_time::Ticks;

use crate::error::EngineError;
use crate::history::{HistoryEntry, MAX_HISTORY_ENTRIES, derive_inverse_ops};
use crate::timeline::{
    ClipMovedReplay, ClipSplitReplay, ClipSplitRevertedReplay, ClipTrimmedReplay, apply_move_clip,
    apply_ripple_delete, apply_split_clip, apply_trim_clip, past_source_end, replay_clip_moved,
    replay_clip_split, replay_clip_split_reverted, replay_clip_trimmed,
    replay_timeline_ripple_applied, validate_audio_clip_source_bounds,
};
use crate::transcript_cut::{
    TranscriptCutReplay, apply_transcript_cut, replay_transcript_cut_applied,
};

/// In-memory typed Command Bus owning a [`Project`], attached Copy Doc contents, loaded
/// [`TranscriptDocument`]s, monotonic `revision: u64`, and deterministic Undo/Redo stacks.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandBus {
    project: Project,
    copy_docs: BTreeMap<String, String>,
    transcript_docs: BTreeMap<String, TranscriptDocument>,
    revision: u64,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
}

impl CommandBus {
    /// Creates a new [`CommandBus`] at `revision = 0` with empty Copy Docs, transcripts, and Undo/Redo stacks.
    pub fn new(project: Project) -> Result<Self, EngineError> {
        Self::new_with_copy_docs(project, BTreeMap::new())
    }

    /// Creates a new [`CommandBus`] at `revision = 0` with validated attached Copy Doc contents.
    pub fn new_with_copy_docs(
        project: Project,
        copy_docs: BTreeMap<String, String>,
    ) -> Result<Self, EngineError> {
        Self::new_with_assets(project, copy_docs, BTreeMap::new())
    }

    /// Creates a new [`CommandBus`] at `revision = 0` with validated Copy Docs and loaded
    /// [`TranscriptDocument`]s.
    pub fn new_with_assets(
        project: Project,
        copy_docs: BTreeMap<String, String>,
        transcript_docs: BTreeMap<String, TranscriptDocument>,
    ) -> Result<Self, EngineError> {
        project.validate()?;
        validate_copy_docs_consistency(&project, &copy_docs)?;
        validate_transcript_docs_consistency(&project, &transcript_docs)?;
        Ok(Self {
            project,
            copy_docs,
            transcript_docs,
            revision: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Reconstructs a [`CommandBus`] from validated state and persisted Undo/Redo stacks.
    pub fn from_parts(
        project: Project,
        revision: u64,
        undo_stack: Vec<HistoryEntry>,
        redo_stack: Vec<HistoryEntry>,
    ) -> Result<Self, EngineError> {
        Self::from_parts_with_copy_docs(project, BTreeMap::new(), revision, undo_stack, redo_stack)
    }

    /// Reconstructs a [`CommandBus`] from validated document, Copy Docs, and persisted Undo/Redo stacks.
    pub fn from_parts_with_copy_docs(
        project: Project,
        copy_docs: BTreeMap<String, String>,
        revision: u64,
        undo_stack: Vec<HistoryEntry>,
        redo_stack: Vec<HistoryEntry>,
    ) -> Result<Self, EngineError> {
        Self::from_parts_with_assets(
            project,
            copy_docs,
            BTreeMap::new(),
            revision,
            undo_stack,
            redo_stack,
        )
    }

    /// Reconstructs a [`CommandBus`] from validated document, Copy Docs, loaded transcripts, and
    /// persisted Undo/Redo stacks.
    pub fn from_parts_with_assets(
        project: Project,
        copy_docs: BTreeMap<String, String>,
        transcript_docs: BTreeMap<String, TranscriptDocument>,
        revision: u64,
        undo_stack: Vec<HistoryEntry>,
        redo_stack: Vec<HistoryEntry>,
    ) -> Result<Self, EngineError> {
        project.validate()?;
        validate_copy_docs_consistency(&project, &copy_docs)?;
        validate_transcript_docs_consistency(&project, &transcript_docs)?;
        if (!undo_stack.is_empty() || !redo_stack.is_empty()) && revision == 0 {
            return Err(EngineError::CorruptHistory {
                reason: "non-empty undo/redo history cannot have revision 0",
            });
        }
        if undo_stack.len().saturating_add(redo_stack.len()) > MAX_HISTORY_ENTRIES {
            return Err(EngineError::CorruptHistory {
                reason: "persisted undo/redo history exceeds maximum allowed entries",
            });
        }
        for entry in &undo_stack {
            entry.validate()?;
        }
        for entry in &redo_stack {
            entry.validate()?;
        }
        Ok(Self {
            project,
            copy_docs,
            transcript_docs,
            revision,
            undo_stack,
            redo_stack,
        })
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn copy_docs(&self) -> &BTreeMap<String, String> {
        &self.copy_docs
    }

    pub fn copy_doc_content(&self, path: &str) -> Option<&str> {
        self.copy_docs.get(path).map(String::as_str)
    }

    pub fn transcript_docs(&self) -> &BTreeMap<String, TranscriptDocument> {
        &self.transcript_docs
    }

    pub fn transcript_doc(&self, id: &str) -> Option<&TranscriptDocument> {
        self.transcript_docs.get(id)
    }

    pub(crate) fn insert_loaded_transcript_doc(
        &mut self,
        transcript_id: String,
        doc: TranscriptDocument,
    ) -> Result<(), EngineError> {
        doc.validate()?;
        self.transcript_docs.insert(transcript_id, doc);
        Ok(())
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn undo_stack(&self) -> &[HistoryEntry] {
        &self.undo_stack
    }

    pub fn redo_stack(&self) -> &[HistoryEntry] {
        &self.redo_stack
    }

    pub(crate) fn drop_oldest_undo_entries(&mut self, count: usize) -> usize {
        let to_drop = count.min(self.undo_stack.len());
        if to_drop > 0 {
            let _ = self.undo_stack.drain(..to_drop);
        }
        to_drop
    }

    /// Validates and executes every [`Command`] in `tx` atomically.
    ///
    /// On success, increments `revision` by 1, pushes one undoable step, clears the redo stack,
    /// and returns the resulting [`DocumentDiff`].
    /// On any validation or execution error, rolls back completely with zero mutation to `project`,
    /// `revision`, or Undo/Redo history.
    pub fn commit(
        &mut self,
        tx: Transaction,
        timestamp: impl Into<String>,
    ) -> Result<DocumentDiff, EngineError> {
        tx.validate()?;
        let next_revision = self
            .revision
            .checked_add(1)
            .ok_or(EngineError::RevisionOverflow)?;

        let next_updated_at = timestamp.into();
        if next_updated_at.trim().is_empty() || next_updated_at.contains('\0') {
            return Err(EngineError::Doc(zonda_doc::DocError::InvalidField {
                field: "updated_at",
                reason: "timestamp cannot be empty or contain NUL bytes",
            }));
        }

        let Transaction { label, commands } = tx;
        let previous_updated_at = self.project.updated_at.clone();

        let mut candidate = self.project.clone();
        let mut candidate_copy_docs = self.copy_docs.clone();
        let mut candidate_transcript_docs = self.transcript_docs.clone();
        let mut forward_ops = Vec::with_capacity(commands.len());
        let mut inverse_ops = Vec::with_capacity(commands.len());

        for cmd in commands {
            let (fwd, inv) = apply_command(
                &mut candidate,
                &mut candidate_copy_docs,
                &mut candidate_transcript_docs,
                cmd,
            )
            .map_err(|err| match err {
                EngineError::Doc(DocError::ClipPastSourceEnd { clip_id, .. }) => {
                    past_source_end(clip_id)
                }
                other => other,
            })?;
            forward_ops.push(fwd);
            inverse_ops.push(inv);
        }
        inverse_ops.reverse();

        candidate.updated_at = next_updated_at.clone();
        candidate.validate()?;
        validate_copy_docs_consistency(&candidate, &candidate_copy_docs)?;
        if forward_ops
            .iter()
            .any(|op| matches!(op, DiffOp::DocumentReplaced { .. }))
        {
            let dropped =
                reconcile_transcript_docs_after_replace(&candidate, &mut candidate_transcript_docs);
            if !dropped.is_empty() {
                let mut fwd_updates = BTreeMap::new();
                let mut inv_updates = BTreeMap::new();
                for (id, old_doc) in dropped {
                    fwd_updates.insert(
                        id.clone(),
                        TranscriptDocDelta::Replaced {
                            old_transcript_doc: Some(Box::new(old_doc.clone())),
                            new_transcript_doc: None,
                        },
                    );
                    inv_updates.insert(
                        id,
                        TranscriptDocDelta::Replaced {
                            old_transcript_doc: None,
                            new_transcript_doc: Some(Box::new(old_doc)),
                        },
                    );
                }
                forward_ops.push(DiffOp::TranscriptDocsUpdated {
                    updates: fwd_updates,
                });
                inverse_ops.insert(
                    0,
                    DiffOp::TranscriptDocsUpdated {
                        updates: inv_updates,
                    },
                );
            }
        }
        validate_transcript_docs_consistency(&candidate, &candidate_transcript_docs)?;

        let diff = DocumentDiff {
            base_revision: self.revision,
            revision: next_revision,
            kind: DiffKind::Commit,
            label: label.clone(),
            ops: forward_ops.clone(),
        };
        diff.validate()?;

        let stored_inverse_ops = match derive_inverse_ops(&forward_ops) {
            Some(derived) if derived == inverse_ops => Vec::new(),
            _ => inverse_ops,
        };

        let entry = HistoryEntry {
            label,
            forward_ops,
            inverse_ops: stored_inverse_ops,
            previous_updated_at,
            next_updated_at,
        };
        entry.validate()?;

        self.project = candidate;
        self.copy_docs = candidate_copy_docs;
        self.transcript_docs = candidate_transcript_docs;
        self.revision = next_revision;
        self.undo_stack.push(entry);
        self.redo_stack.clear();
        if self.undo_stack.len() > MAX_HISTORY_ENTRIES {
            let overflow = self.undo_stack.len() - MAX_HISTORY_ENTRIES;
            let _ = self.undo_stack.drain(..overflow);
        }

        Ok(diff)
    }

    pub(crate) fn clear_redo(&mut self) {
        self.redo_stack.clear();
    }

    /// Deterministically reverts the most recent committed [`Transaction`] atomically.
    pub fn undo(&mut self) -> Result<DocumentDiff, EngineError> {
        let (diff, _) = self.undo_with_removed_transcript_restores()?;
        Ok(diff)
    }

    pub(crate) fn undo_with_removed_transcript_restores(
        &mut self,
    ) -> Result<(DocumentDiff, Vec<(String, TranscriptDocument)>), EngineError> {
        self.apply_undo()
            .map_err(|err| unusable_step(self.undo_stack.last(), err))
    }

    fn apply_undo(
        &mut self,
    ) -> Result<(DocumentDiff, Vec<(String, TranscriptDocument)>), EngineError> {
        let entry = self
            .undo_stack
            .last()
            .ok_or(EngineError::NothingToUndo)?
            .clone();
        let next_revision = self
            .revision
            .checked_add(1)
            .ok_or(EngineError::RevisionOverflow)?;

        let inverse_ops = entry.resolved_inverse_ops()?;
        let mut candidate = self.project.clone();
        let mut candidate_copy_docs = self.copy_docs.clone();
        let mut candidate_transcript_docs = self.transcript_docs.clone();
        let mut modified_transcript_ids: BTreeSet<String> = BTreeSet::new();
        let mut removed_transcript_restores: Vec<(String, TranscriptDocument)> = Vec::new();
        for op in &inverse_ops {
            match op {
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
                    modified_transcript_ids.insert(transcript_id.clone());
                }
                DiffOp::TranscriptDocsUpdated { updates } => {
                    for id in updates.keys() {
                        modified_transcript_ids.insert(id.clone());
                    }
                }
                DiffOp::TranscriptRemoved { transcript_id } => {
                    if modified_transcript_ids.contains(transcript_id)
                        && let (Some(asset), Some(doc)) = (
                            candidate.transcripts.get(transcript_id),
                            candidate_transcript_docs.get(transcript_id),
                        )
                    {
                        removed_transcript_restores.push((asset.asset_path.clone(), doc.clone()));
                    }
                }
                _ => {}
            }
            apply_diff_op(
                &mut candidate,
                &mut candidate_copy_docs,
                &mut candidate_transcript_docs,
                op,
            )?;
        }
        candidate.updated_at = entry.previous_updated_at.clone();
        candidate.validate()?;
        validate_copy_docs_consistency(&candidate, &candidate_copy_docs)?;
        if inverse_ops
            .iter()
            .any(|op| matches!(op, DiffOp::DocumentReplaced { .. }))
        {
            let _ =
                reconcile_transcript_docs_after_replace(&candidate, &mut candidate_transcript_docs);
        }
        validate_transcript_docs_consistency(&candidate, &candidate_transcript_docs)?;

        let diff = DocumentDiff {
            base_revision: self.revision,
            revision: next_revision,
            kind: DiffKind::Undo,
            label: entry.label.clone(),
            ops: inverse_ops,
        };
        diff.validate()?;

        let popped = self.undo_stack.pop().ok_or(EngineError::NothingToUndo)?;
        self.redo_stack.push(popped);
        self.project = candidate;
        self.copy_docs = candidate_copy_docs;
        self.transcript_docs = candidate_transcript_docs;
        self.revision = next_revision;

        Ok((diff, removed_transcript_restores))
    }

    /// Deterministically reapplies the most recently undone [`Transaction`] atomically.
    pub fn redo(&mut self) -> Result<DocumentDiff, EngineError> {
        self.apply_redo()
            .map_err(|err| unusable_step(self.redo_stack.last(), err))
    }

    fn apply_redo(&mut self) -> Result<DocumentDiff, EngineError> {
        let entry = self
            .redo_stack
            .last()
            .ok_or(EngineError::NothingToRedo)?
            .clone();
        let next_revision = self
            .revision
            .checked_add(1)
            .ok_or(EngineError::RevisionOverflow)?;

        let mut candidate = self.project.clone();
        let mut candidate_copy_docs = self.copy_docs.clone();
        let mut candidate_transcript_docs = self.transcript_docs.clone();
        for op in &entry.forward_ops {
            apply_diff_op(
                &mut candidate,
                &mut candidate_copy_docs,
                &mut candidate_transcript_docs,
                op,
            )?;
        }
        candidate.updated_at = entry.next_updated_at.clone();
        candidate.validate()?;
        validate_copy_docs_consistency(&candidate, &candidate_copy_docs)?;
        if entry
            .forward_ops
            .iter()
            .any(|op| matches!(op, DiffOp::DocumentReplaced { .. }))
        {
            let _ =
                reconcile_transcript_docs_after_replace(&candidate, &mut candidate_transcript_docs);
        }
        validate_transcript_docs_consistency(&candidate, &candidate_transcript_docs)?;

        let diff = DocumentDiff {
            base_revision: self.revision,
            revision: next_revision,
            kind: DiffKind::Redo,
            label: entry.label.clone(),
            ops: entry.forward_ops.clone(),
        };
        diff.validate()?;

        let popped = self.redo_stack.pop().ok_or(EngineError::NothingToRedo)?;
        self.undo_stack.push(popped);
        self.project = candidate;
        self.copy_docs = candidate_copy_docs;
        self.transcript_docs = candidate_transcript_docs;
        self.revision = next_revision;

        Ok(diff)
    }
}

/// Names the step when `err` says that it leads to a clip that reads past the end of its source.
fn unusable_step(step: Option<&HistoryEntry>, err: EngineError) -> EngineError {
    match (step, err) {
        (
            Some(step),
            err @ (EngineError::Doc(DocError::ClipPastSourceEnd { .. })
            | EngineError::SourceBoundsOutOfRange { .. }),
        ) => EngineError::UnusableHistoryStep {
            label: step.label.clone(),
            source: Box::new(err),
        },
        (_, err) => err,
    }
}

fn find_page<'a>(
    project: &'a Project,
    composition_id: &str,
    page_id: &str,
) -> Result<&'a Page, EngineError> {
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| EngineError::NotFound {
                kind: "composition",
                id: composition_id.to_string(),
            })?;
    let Composition {
        id: _,
        name: _,
        body,
    } = composition;
    match body {
        CompositionKind::Static { pages } => pages
            .iter()
            .find(|page| page.id == page_id)
            .ok_or_else(|| EngineError::NotFound {
                kind: "page",
                id: page_id.to_string(),
            }),
        CompositionKind::Timed { timeline: _ } => Err(EngineError::Doc(DocError::InvalidField {
            field: "composition_id",
            reason: "page commands require a static composition",
        })),
    }
}

fn find_timeline_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Timeline, EngineError> {
    let composition = project
        .compositions
        .get_mut(composition_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "composition",
            id: composition_id.to_string(),
        })?;
    let Composition {
        id: _,
        name: _,
        body,
    } = composition;
    match body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(EngineError::Doc(DocError::InvalidField {
            field: "composition_id",
            reason: "track commands require a timed composition",
        })),
    }
}

fn find_static_pages_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Vec<Page>, EngineError> {
    let composition = project
        .compositions
        .get_mut(composition_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "composition",
            id: composition_id.to_string(),
        })?;
    let Composition {
        id: _,
        name: _,
        body,
    } = composition;
    match body {
        CompositionKind::Static { pages } => Ok(pages),
        CompositionKind::Timed { timeline: _ } => {
            Err(EngineError::Doc(zonda_doc::DocError::InvalidField {
                field: "composition_id",
                reason: "page commands require a static composition",
            }))
        }
    }
}

fn find_page_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
    page_id: &str,
) -> Result<&'a mut Page, EngineError> {
    let pages = find_static_pages_mut(project, composition_id)?;
    pages
        .iter_mut()
        .find(|page| page.id == page_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "page",
            id: page_id.to_string(),
        })
}

fn find_layer_index(page: &Page, layer_id: &str) -> Result<usize, EngineError> {
    page.layers
        .iter()
        .position(|layer| layer.id == layer_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "layer",
            id: layer_id.to_string(),
        })
}

fn find_layer_mut<'a>(page: &'a mut Page, layer_id: &str) -> Result<&'a mut Layer, EngineError> {
    page.layers
        .iter_mut()
        .find(|layer| layer.id == layer_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "layer",
            id: layer_id.to_string(),
        })
}

fn find_timeline_ref<'a>(
    project: &'a Project,
    composition_id: &str,
) -> Result<&'a Timeline, EngineError> {
    let composition =
        project
            .compositions
            .get(composition_id)
            .ok_or_else(|| EngineError::NotFound {
                kind: "composition",
                id: composition_id.to_string(),
            })?;
    match &composition.body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(EngineError::Doc(DocError::InvalidField {
            field: "composition_id",
            reason: "timeline commands require a timed composition",
        })),
    }
}

fn timeline_duration(project: &Project, composition_id: &str) -> Result<Ticks, EngineError> {
    Ok(find_timeline_ref(project, composition_id)?.duration)
}

fn find_audio_track_index(
    project: &Project,
    composition_id: &str,
    track_id: &str,
) -> Result<usize, EngineError> {
    let tracks = project
        .audio_tracks
        .get(composition_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "audio_track",
            id: track_id.to_string(),
        })?;
    tracks
        .iter()
        .position(|track| track.id == track_id)
        .ok_or_else(|| EngineError::NotFound {
            kind: "audio_track",
            id: track_id.to_string(),
        })
}

fn composition_has_track_id(project: &Project, composition_id: &str, track_id: &str) -> bool {
    let in_timeline = match project
        .compositions
        .get(composition_id)
        .map(|composition| &composition.body)
    {
        Some(CompositionKind::Timed { timeline }) => {
            timeline.tracks.iter().any(|track| track.id == track_id)
        }
        Some(CompositionKind::Static { pages: _ }) | None => false,
    };
    in_timeline
        || project
            .audio_tracks(composition_id)
            .iter()
            .any(|track| track.id == track_id)
}

fn composition_has_clip_id(project: &Project, composition_id: &str, clip_id: &str) -> bool {
    let in_timeline = match project
        .compositions
        .get(composition_id)
        .map(|composition| &composition.body)
    {
        Some(CompositionKind::Timed { timeline }) => timeline
            .tracks
            .iter()
            .any(|track| track.clips.iter().any(|clip| clip.id == clip_id)),
        Some(CompositionKind::Static { pages: _ }) | None => false,
    };
    in_timeline
        || project
            .audio_tracks(composition_id)
            .iter()
            .any(|track| track.clips.iter().any(|clip| clip.id == clip_id))
}

fn validate_audio_gain_engine(gain: f32, field: &'static str) -> Result<(), EngineError> {
    if !gain.is_finite() || !(0.0..=MAX_AUDIO_GAIN).contains(&gain) {
        return Err(EngineError::Doc(DocError::InvalidField {
            field,
            reason: "audio gain must be finite and within [0.0, MAX_AUDIO_GAIN]",
        }));
    }
    Ok(())
}

fn validate_audio_clip_dynamic(
    project: &Project,
    clip: &AudioClip,
    timeline_duration: Ticks,
) -> Result<(), EngineError> {
    let _ = clip.validate(&project.media, timeline_duration)?;
    validate_audio_clip_source_bounds(
        &clip.id,
        &project.media,
        &clip.media_id,
        clip.duration,
        clip.source_in,
        clip.playback_rate,
    )
}

fn validate_audio_track_dynamic(
    project: &Project,
    track: &AudioTrack,
    timeline_duration: Ticks,
) -> Result<(), EngineError> {
    track.validate(&project.media, timeline_duration)?;
    for clip in &track.clips {
        validate_audio_clip_source_bounds(
            &clip.id,
            &project.media,
            &clip.media_id,
            clip.duration,
            clip.source_in,
            clip.playback_rate,
        )?;
    }
    Ok(())
}

fn apply_shape_patch(
    shape: &mut ShapeLayer,
    geometry: Option<ShapeGeometry>,
    fill: Option<ShapeFill>,
    stroke: Option<ShapeStrokeUpdate>,
    corner_radius: Option<f32>,
) -> Result<(), EngineError> {
    if let Some(geom) = geometry {
        shape.geometry = geom;
    }
    if let Some(next_fill) = fill {
        shape.fill = next_fill;
    }
    if let Some(stroke_upd) = stroke {
        match stroke_upd {
            ShapeStrokeUpdate::Set { stroke: next_s } => shape.stroke = Some(next_s),
            ShapeStrokeUpdate::Clear => shape.stroke = None,
        }
    }
    if let Some(radius) = corner_radius {
        match &mut shape.geometry {
            ShapeGeometry::Rect {
                width: _,
                height: _,
                corner_radius: r,
            } => *r = radius,
            ShapeGeometry::Ellipse {
                width: _,
                height: _,
            }
            | ShapeGeometry::Line { x2: _, y2: _ } => {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "command.corner_radius",
                    reason: "corner_radius applies only to rect shapes",
                }));
            }
        }
    }
    Ok(())
}

fn apply_command(
    project: &mut Project,
    copy_docs: &mut BTreeMap<String, String>,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
    cmd: Command,
) -> Result<(DiffOp, DiffOp), EngineError> {
    cmd.validate()?;

    match cmd {
        Command::CreateComposition { composition } => {
            if project.compositions.contains_key(&composition.id) {
                return Err(EngineError::DuplicateId {
                    kind: "composition",
                    id: composition.id,
                });
            }
            composition.validate_with_transcripts(&project.media, &project.transcripts)?;
            let composition_id = composition.id.clone();
            project
                .compositions
                .insert(composition_id.clone(), composition.clone());
            Ok((
                DiffOp::CompositionCreated { composition },
                DiffOp::CompositionRemoved { composition_id },
            ))
        }
        Command::CreateDeliverable { deliverable } => {
            if project.deliverables.contains_key(&deliverable.id) {
                return Err(EngineError::DuplicateId {
                    kind: "deliverable",
                    id: deliverable.id,
                });
            }
            if !deliverable.copy_docs.is_empty() {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "deliverable.copy_docs",
                    reason: "create_deliverable cannot attach copy_docs without file content; use CreateCopyDoc",
                }));
            }
            deliverable.validate(&project.compositions)?;
            let deliverable_id = deliverable.id.clone();
            project
                .deliverables
                .insert(deliverable_id.clone(), deliverable.clone());
            Ok((
                DiffOp::DeliverableCreated { deliverable },
                DiffOp::DeliverableRemoved { deliverable_id },
            ))
        }
        Command::RenameDeliverable {
            deliverable_id,
            name,
        } => {
            validate_label(&name, "deliverable.name")?;
            let deliverable = project
                .deliverables
                .get_mut(&deliverable_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "deliverable",
                    id: deliverable_id.clone(),
                })?;
            let old_name = std::mem::replace(&mut deliverable.name, name.clone());
            Ok((
                DiffOp::DeliverableRenamed {
                    deliverable_id: deliverable_id.clone(),
                    old_name: old_name.clone(),
                    new_name: name.clone(),
                },
                DiffOp::DeliverableRenamed {
                    deliverable_id,
                    old_name: name,
                    new_name: old_name,
                },
            ))
        }
        Command::RenamePage {
            composition_id,
            page_id,
            name,
        } => {
            validate_label(&name, "page.name")?;
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let old_name = std::mem::replace(&mut page.name, name.clone());
            Ok((
                DiffOp::PageRenamed {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    old_name: old_name.clone(),
                    new_name: name.clone(),
                },
                DiffOp::PageRenamed {
                    composition_id,
                    page_id,
                    old_name: name,
                    new_name: old_name,
                },
            ))
        }
        Command::AddPage {
            composition_id,
            page,
            index,
        } => {
            page.validate(&project.media)?;
            let pages = find_static_pages_mut(project, &composition_id)?;
            if pages.len() >= MAX_STATIC_PAGES {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "composition.pages",
                    reason: "static composition exceeds maximum allowed pages",
                }));
            }
            if pages.iter().any(|existing| existing.id == page.id) {
                return Err(EngineError::DuplicateId {
                    kind: "page",
                    id: page.id,
                });
            }
            let len = pages.len();
            let insert_idx = match index {
                Some(idx) => {
                    if idx > len {
                        return Err(EngineError::IndexOutOfBounds { index: idx, len });
                    }
                    idx
                }
                None => len,
            };
            let page_id = page.id.clone();
            pages.insert(insert_idx, page.clone());
            Ok((
                DiffOp::PageAdded {
                    composition_id: composition_id.clone(),
                    index: insert_idx,
                    page,
                },
                DiffOp::PageRemoved {
                    composition_id,
                    index: insert_idx,
                    page_id,
                },
            ))
        }
        Command::ReorderPage {
            composition_id,
            page_id,
            to_index,
        } => {
            let pages = find_static_pages_mut(project, &composition_id)?;
            let from_index = pages.iter().position(|p| p.id == page_id).ok_or_else(|| {
                EngineError::NotFound {
                    kind: "page",
                    id: page_id.clone(),
                }
            })?;
            let len = pages.len();
            if to_index >= len {
                return Err(EngineError::IndexOutOfBounds {
                    index: to_index,
                    len,
                });
            }
            let moved = pages.remove(from_index);
            pages.insert(to_index, moved);
            Ok((
                DiffOp::PageReordered {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    from_index,
                    to_index,
                },
                DiffOp::PageReordered {
                    composition_id,
                    page_id,
                    from_index: to_index,
                    to_index: from_index,
                },
            ))
        }
        Command::AddLayer {
            composition_id,
            page_id,
            layer,
            index,
        } => {
            layer.validate(&project.media)?;
            let page = find_page_mut(project, &composition_id, &page_id)?;
            if page.layers.iter().any(|existing| existing.id == layer.id) {
                return Err(EngineError::DuplicateId {
                    kind: "layer",
                    id: layer.id,
                });
            }
            let len = page.layers.len();
            let insert_idx = match index {
                Some(idx) => {
                    if idx > len {
                        return Err(EngineError::IndexOutOfBounds { index: idx, len });
                    }
                    idx
                }
                None => len,
            };
            let layer_id = layer.id.clone();
            page.layers.insert(insert_idx, layer.clone());
            Ok((
                DiffOp::LayerAdded {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    index: insert_idx,
                    layer,
                },
                DiffOp::LayerRemoved {
                    composition_id,
                    page_id,
                    index: insert_idx,
                    layer_id,
                },
            ))
        }
        Command::TransformLayer {
            composition_id,
            page_id,
            layer_id,
            transform,
        } => {
            transform.validate()?;
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let layer = find_layer_mut(page, &layer_id)?;
            if layer.locked {
                return Err(EngineError::LayerLocked { layer_id });
            }
            let old_transform = layer.transform;
            layer.transform = transform;
            Ok((
                DiffOp::LayerTransformed {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    old_transform,
                    new_transform: transform,
                },
                DiffOp::LayerTransformed {
                    composition_id,
                    page_id,
                    layer_id,
                    old_transform: transform,
                    new_transform: old_transform,
                },
            ))
        }
        Command::ReorderLayer {
            composition_id,
            page_id,
            layer_id,
            to_index,
        } => {
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let from_index = find_layer_index(page, &layer_id)?;
            let len = page.layers.len();
            if to_index >= len {
                return Err(EngineError::IndexOutOfBounds {
                    index: to_index,
                    len,
                });
            }
            let is_locked = page
                .layers
                .get(from_index)
                .map(|layer| layer.locked)
                .ok_or(EngineError::IndexOutOfBounds {
                    index: from_index,
                    len,
                })?;
            if is_locked {
                return Err(EngineError::LayerLocked { layer_id });
            }
            let moved = page.layers.remove(from_index);
            page.layers.insert(to_index, moved);
            Ok((
                DiffOp::LayerReordered {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    from_index,
                    to_index,
                },
                DiffOp::LayerReordered {
                    composition_id,
                    page_id,
                    layer_id,
                    from_index: to_index,
                    to_index: from_index,
                },
            ))
        }
        Command::SetLayerVisibility {
            composition_id,
            page_id,
            layer_id,
            visible,
        } => {
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let layer = find_layer_mut(page, &layer_id)?;
            let old_visible = layer.visible;
            layer.visible = visible;
            Ok((
                DiffOp::LayerVisibilityChanged {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    old_visible,
                    new_visible: visible,
                },
                DiffOp::LayerVisibilityChanged {
                    composition_id,
                    page_id,
                    layer_id,
                    old_visible: visible,
                    new_visible: old_visible,
                },
            ))
        }
        Command::SetLayerLock {
            composition_id,
            page_id,
            layer_id,
            locked,
        } => {
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let layer = find_layer_mut(page, &layer_id)?;
            let old_locked = layer.locked;
            layer.locked = locked;
            Ok((
                DiffOp::LayerLockChanged {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    old_locked,
                    new_locked: locked,
                },
                DiffOp::LayerLockChanged {
                    composition_id,
                    page_id,
                    layer_id,
                    old_locked: locked,
                    new_locked: old_locked,
                },
            ))
        }
        Command::RestoreDocument {
            document,
            copy_docs: next_copy_docs,
        } => {
            document.validate()?;
            validate_copy_docs_consistency(&document, &next_copy_docs)?;
            let previous = Box::new(project.clone());

            // Store only changed, added, or removed Copy Docs in DocumentReplaced so undo history
            // stays proportional to the change instead of duplicating unchanged Markdown files.
            let mut diff_prev_copy_docs = BTreeMap::new();
            for (path, old_val) in copy_docs.iter() {
                if next_copy_docs.get(path) != Some(old_val) {
                    diff_prev_copy_docs.insert(path.clone(), old_val.clone());
                }
            }
            let mut diff_next_copy_docs = BTreeMap::new();
            for (path, new_val) in &next_copy_docs {
                if copy_docs.get(path) != Some(new_val) {
                    diff_next_copy_docs.insert(path.clone(), new_val.clone());
                }
            }

            *project = (*document).clone();
            *copy_docs = next_copy_docs;
            Ok((
                DiffOp::DocumentReplaced {
                    previous: previous.clone(),
                    next: document.clone(),
                    previous_copy_docs: diff_prev_copy_docs.clone(),
                    next_copy_docs: diff_next_copy_docs.clone(),
                },
                DiffOp::DocumentReplaced {
                    previous: document,
                    next: previous,
                    previous_copy_docs: diff_next_copy_docs,
                    next_copy_docs: diff_prev_copy_docs,
                },
            ))
        }
        Command::RestoreTranscriptDocs { transcripts } => {
            let mut forward_updates = BTreeMap::new();
            let mut inverse_updates = BTreeMap::new();
            for (transcript_id, transcript) in transcripts {
                if let Some(ref doc) = transcript {
                    doc.validate()?;
                    if doc.id != transcript_id {
                        return Err(EngineError::InvalidTranscriptCut {
                            reason: "transcript document id must match transcript_id",
                        });
                    }
                }
                let old_doc = match &transcript {
                    Some(new_doc) => transcript_docs
                        .insert(transcript_id.clone(), (**new_doc).clone())
                        .map(Box::new),
                    None => transcript_docs.remove(&transcript_id).map(Box::new),
                };
                let forward_delta =
                    TranscriptDocDelta::from_docs(old_doc.as_deref(), transcript.as_deref())?;
                let inverse_delta = forward_delta.invert()?;
                forward_updates.insert(transcript_id.clone(), forward_delta);
                inverse_updates.insert(transcript_id, inverse_delta);
            }
            Ok((
                DiffOp::TranscriptDocsUpdated {
                    updates: forward_updates,
                },
                DiffOp::TranscriptDocsUpdated {
                    updates: inverse_updates,
                },
            ))
        }
        Command::CreateCopyDoc {
            deliverable_id,
            copy_doc,
            content,
        } => {
            copy_doc.validate()?;
            validate_copy_doc_content(&content)?;

            if copy_docs.len() >= MAX_COPY_DOCS_PER_PROJECT {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "copy_docs",
                    reason: "project exceeds maximum allowed Copy Docs (256)",
                }));
            }

            // Reject duplicate path across all Deliverables or active copy_docs map.
            let path_in_use = copy_docs.contains_key(&copy_doc.path)
                || project.deliverables.values().any(|deliv| {
                    deliv
                        .copy_docs
                        .iter()
                        .any(|existing| existing.path == copy_doc.path)
                });
            if path_in_use {
                return Err(EngineError::DuplicateId {
                    kind: "copy_doc_path",
                    id: copy_doc.path,
                });
            }

            let deliverable = project
                .deliverables
                .get_mut(&deliverable_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "deliverable",
                    id: deliverable_id.clone(),
                })?;
            if deliverable.copy_docs.len() >= MAX_COPY_DOCS_PER_DELIVERABLE {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "deliverable.copy_docs",
                    reason: "deliverable exceeds maximum attached copy docs",
                }));
            }
            if deliverable
                .copy_docs
                .iter()
                .any(|existing| existing.id == copy_doc.id)
            {
                return Err(EngineError::DuplicateId {
                    kind: "copy_doc",
                    id: copy_doc.id,
                });
            }

            let copy_doc_id = copy_doc.id.clone();
            let path = copy_doc.path.clone();
            deliverable.copy_docs.push(copy_doc.clone());
            copy_docs.insert(path.clone(), content.clone());
            Ok((
                DiffOp::CopyDocCreated {
                    deliverable_id: deliverable_id.clone(),
                    copy_doc,
                    content,
                },
                DiffOp::CopyDocRemoved {
                    deliverable_id,
                    copy_doc_id,
                    path,
                },
            ))
        }
        Command::UpdateCopyDoc {
            deliverable_id,
            copy_doc_id,
            content,
        } => {
            validate_copy_doc_content(&content)?;
            let deliverable =
                project
                    .deliverables
                    .get(&deliverable_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "deliverable",
                        id: deliverable_id.clone(),
                    })?;
            let copy_doc = deliverable
                .copy_docs
                .iter()
                .find(|existing| existing.id == copy_doc_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "copy_doc",
                    id: copy_doc_id.clone(),
                })?;
            let path = copy_doc.path.clone();
            let old_content = copy_docs
                .get(&path)
                .cloned()
                .ok_or(EngineError::CorruptHistory {
                    reason: "attached copy doc content missing from command bus state",
                })?;
            copy_docs.insert(path.clone(), content.clone());
            Ok((
                DiffOp::CopyDocUpdated {
                    path: path.clone(),
                    old_content: Some(old_content.clone()),
                    new_content: Some(content.clone()),
                },
                DiffOp::CopyDocUpdated {
                    path,
                    old_content: Some(content),
                    new_content: Some(old_content),
                },
            ))
        }
        Command::ResizeComposition {
            composition_id,
            width,
            height,
        } => {
            let composition = project
                .compositions
                .get_mut(&composition_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "composition",
                    id: composition_id.clone(),
                })?;
            let (old_dimensions, new_dimensions) = match &mut composition.body {
                CompositionKind::Static { pages } => {
                    let old_pages: Vec<PageDimensions> = pages
                        .iter()
                        .map(|p| PageDimensions {
                            page_id: p.id.clone(),
                            width: p.width,
                            height: p.height,
                        })
                        .collect();
                    let new_pages: Vec<PageDimensions> = pages
                        .iter()
                        .map(|p| PageDimensions {
                            page_id: p.id.clone(),
                            width,
                            height,
                        })
                        .collect();
                    for page in pages.iter_mut() {
                        page.width = width;
                        page.height = height;
                    }
                    (
                        CompositionDimensions::Static { pages: old_pages },
                        CompositionDimensions::Static { pages: new_pages },
                    )
                }
                CompositionKind::Timed { timeline } => {
                    let old_dims = CompositionDimensions::Timed {
                        width: timeline.width,
                        height: timeline.height,
                    };
                    timeline.width = width;
                    timeline.height = height;
                    let new_dims = CompositionDimensions::Timed { width, height };
                    (old_dims, new_dims)
                }
            };
            Ok((
                DiffOp::CompositionResized {
                    composition_id: composition_id.clone(),
                    old_dimensions: old_dimensions.clone(),
                    new_dimensions: new_dimensions.clone(),
                },
                DiffOp::CompositionResized {
                    composition_id,
                    old_dimensions: new_dimensions,
                    new_dimensions: old_dimensions,
                },
            ))
        }
        Command::SetProjectExt { namespace, value } => {
            let old_value = project.ext.get(&namespace).cloned();
            match &value {
                Some(new_val) => {
                    project.ext.insert(namespace.clone(), new_val.clone());
                }
                None => {
                    let _ = project.ext.remove(&namespace);
                }
            }
            Ok((
                DiffOp::ProjectExtUpdated {
                    namespace: namespace.clone(),
                    old_value: old_value.clone(),
                    new_value: value.clone(),
                },
                DiffOp::ProjectExtUpdated {
                    namespace,
                    old_value: value,
                    new_value: old_value,
                },
            ))
        }
        Command::DefineVariable { variable } => {
            variable.validate()?;
            if project.variables.contains_key(&variable.id) {
                return Err(EngineError::DuplicateId {
                    kind: "variable",
                    id: variable.id.as_str().to_string(),
                });
            }
            if project.variables.len() >= MAX_VARIABLES {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "variables",
                    reason: "project exceeds maximum allowed variable definitions",
                }));
            }
            let variable_id = variable.id.clone();
            project
                .variables
                .insert(variable_id.clone(), variable.clone());
            Ok((
                DiffOp::VariableDefined { variable },
                DiffOp::VariableRemoved { variable_id },
            ))
        }
        Command::SetVariable {
            variable_id,
            value,
            ext,
        } => {
            value.validate()?;
            if let Some(ref map) = ext {
                validate_ext_map(map, "variable.ext", DEFAULT_MAX_JSON_DEPTH)?;
            }
            let existing =
                project
                    .variables
                    .get_mut(&variable_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "variable",
                        id: variable_id.as_str().to_string(),
                    })?;
            let expected_type = existing.value_type();
            let actual_type = value.value_type();
            if actual_type != expected_type {
                return Err(EngineError::VariableTypeMismatch {
                    variable_id: variable_id.as_str().to_string(),
                    expected: expected_type,
                    actual: actual_type,
                });
            }
            let old_value = std::mem::replace(&mut existing.value, value.clone());
            let old_ext = existing.ext.clone();
            let new_ext = match ext {
                Some(updated_ext) => {
                    existing.ext = updated_ext.clone();
                    updated_ext
                }
                None => old_ext.clone(),
            };
            Ok((
                DiffOp::VariableUpdated {
                    variable_id: variable_id.clone(),
                    old_value: old_value.clone(),
                    new_value: value.clone(),
                    old_ext: old_ext.clone(),
                    new_ext: new_ext.clone(),
                },
                DiffOp::VariableUpdated {
                    variable_id,
                    old_value: value,
                    new_value: old_value,
                    old_ext: new_ext,
                    new_ext: old_ext,
                },
            ))
        }
        Command::BindLayerVariable {
            composition_id,
            page_id,
            layer_id,
            property,
            variable_id,
        } => {
            let page = find_page(project, &composition_id, &page_id)?;
            let layer = page
                .layers
                .iter()
                .find(|l| l.id == layer_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "layer",
                    id: layer_id.clone(),
                })?;
            if layer.locked {
                return Err(EngineError::LayerLocked { layer_id });
            }
            property.validate_target_layer(layer)?;

            if let Some(ref target_var_id) = variable_id {
                let variable =
                    project
                        .variables
                        .get(target_var_id)
                        .ok_or_else(|| EngineError::NotFound {
                            kind: "variable",
                            id: target_var_id.as_str().to_string(),
                        })?;
                let expected = property.expected_type();
                let actual = variable.value_type();
                if actual != expected {
                    return Err(EngineError::VariableTypeMismatch {
                        variable_id: target_var_id.as_str().to_string(),
                        expected,
                        actual,
                    });
                }
                property.validate_for_layer(layer, &variable.value, target_var_id)?;

                let is_new_slot = project
                    .layer_binding(&composition_id, &page_id, &layer_id, property)
                    .is_none();
                if is_new_slot && project.variable_bindings.len() >= MAX_VARIABLE_BINDINGS {
                    return Err(EngineError::Doc(DocError::InvalidField {
                        field: "variable_bindings",
                        reason: "project exceeds maximum allowed variable bindings",
                    }));
                }
            }

            let old_variable_id = project.set_layer_binding(
                composition_id.clone(),
                page_id.clone(),
                layer_id.clone(),
                property,
                variable_id.clone(),
            );
            Ok((
                DiffOp::LayerVariableBound {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    property,
                    old_variable_id: old_variable_id.clone(),
                    new_variable_id: variable_id.clone(),
                },
                DiffOp::LayerVariableBound {
                    composition_id,
                    page_id,
                    layer_id,
                    property,
                    old_variable_id: variable_id,
                    new_variable_id: old_variable_id,
                },
            ))
        }
        Command::UpsertCopyDoc { path, content } => {
            if !copy_docs.contains_key(&path) && copy_docs.len() >= MAX_COPY_DOCS_PER_PROJECT {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "copy_docs",
                    reason: "project exceeds maximum allowed Copy Docs (256)",
                }));
            }
            let old_content = copy_docs.insert(path.clone(), content.clone());
            Ok((
                DiffOp::CopyDocUpdated {
                    path: path.clone(),
                    old_content: old_content.clone(),
                    new_content: Some(content.clone()),
                },
                DiffOp::CopyDocUpdated {
                    path,
                    old_content: Some(content),
                    new_content: old_content,
                },
            ))
        }
        Command::DeleteCopyDoc { path } => {
            if project
                .deliverables
                .values()
                .any(|deliv| deliv.copy_docs.iter().any(|existing| existing.path == path))
            {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "copy_docs",
                    reason: "cannot delete Copy Doc that is still attached to a Deliverable",
                }));
            }
            let old_content = copy_docs
                .remove(&path)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "copy_doc",
                    id: path.clone(),
                })?;
            Ok((
                DiffOp::CopyDocUpdated {
                    path: path.clone(),
                    old_content: Some(old_content.clone()),
                    new_content: None,
                },
                DiffOp::CopyDocUpdated {
                    path,
                    old_content: None,
                    new_content: Some(old_content),
                },
            ))
        }
        Command::RegisterTranscript { transcript } => {
            if project.transcripts.contains_key(&transcript.id) {
                return Err(EngineError::DuplicateId {
                    kind: "transcript",
                    id: transcript.id,
                });
            }
            transcript.validate(&project.media)?;
            let transcript_id = transcript.id.clone();
            project
                .transcripts
                .insert(transcript_id.clone(), transcript.clone());
            Ok((
                DiffOp::TranscriptRegistered { transcript },
                DiffOp::TranscriptRemoved { transcript_id },
            ))
        }
        Command::AddTrack {
            composition_id,
            track,
            index,
        } => {
            let timeline_duration = {
                let timeline = find_timeline_mut(project, &composition_id)?;
                timeline.duration
            };
            track.validate_with_transcripts(
                &project.media,
                &project.transcripts,
                timeline_duration,
            )?;
            let timeline = find_timeline_mut(project, &composition_id)?;
            if timeline
                .tracks
                .iter()
                .any(|existing| existing.id == track.id)
            {
                return Err(EngineError::DuplicateId {
                    kind: "track",
                    id: track.id,
                });
            }
            for new_clip in &track.clips {
                if timeline
                    .tracks
                    .iter()
                    .flat_map(|existing| existing.clips.iter())
                    .any(|existing_clip| existing_clip.id == new_clip.id)
                {
                    return Err(EngineError::DuplicateId {
                        kind: "clip",
                        id: new_clip.id.clone(),
                    });
                }
            }
            let len = timeline.tracks.len();
            let insert_idx = match index {
                Some(idx) => {
                    if idx > len {
                        return Err(EngineError::IndexOutOfBounds { index: idx, len });
                    }
                    idx
                }
                None => len,
            };
            let track_id = track.id.clone();
            timeline.tracks.insert(insert_idx, track.clone());
            Ok((
                DiffOp::TrackAdded {
                    composition_id: composition_id.clone(),
                    index: insert_idx,
                    track,
                },
                DiffOp::TrackRemoved {
                    composition_id,
                    index: insert_idx,
                    track_id,
                },
            ))
        }
        Command::TrimClip {
            composition_id,
            track_id,
            clip_id,
            timeline_in,
            duration,
            source_in,
        } => apply_trim_clip(
            project,
            composition_id,
            track_id,
            clip_id,
            timeline_in,
            duration,
            source_in,
        ),
        Command::SplitClip {
            composition_id,
            track_id,
            clip_id,
            split_at,
            new_clip_id,
            new_clip_name,
        } => apply_split_clip(
            project,
            composition_id,
            track_id,
            clip_id,
            split_at,
            new_clip_id,
            new_clip_name,
        ),
        Command::MoveClip {
            composition_id,
            track_id,
            clip_id,
            target_track_id,
            new_timeline_in,
        } => apply_move_clip(
            project,
            composition_id,
            track_id,
            clip_id,
            target_track_id,
            new_timeline_in,
        ),
        Command::RippleDelete {
            composition_id,
            target,
        } => apply_ripple_delete(project, composition_id, target),
        Command::TranscriptCut {
            composition_id,
            transcript_id,
            mode,
            spans,
            timeline_offset,
        } => apply_transcript_cut(
            project,
            transcript_docs,
            composition_id,
            transcript_id,
            mode,
            spans,
            timeline_offset,
        ),
        Command::AddSmartMedia { media } => {
            media.validate()?;
            if project.media.contains_key(&media.id) {
                return Err(EngineError::DuplicateId {
                    kind: "smart_media",
                    id: media.id,
                });
            }
            let media_id = media.id.clone();
            project.media.insert(media_id.clone(), media.clone());
            Ok((
                DiffOp::SmartMediaAdded { media },
                DiffOp::SmartMediaRemoved { media_id },
            ))
        }
        Command::UpdateSmartMedia { media } => {
            media.validate()?;
            let existing = project
                .media
                .get(&media.id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "smart_media",
                    id: media.id.clone(),
                })?
                .clone();
            if existing.kind != media.kind {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "media.kind",
                    reason: "cannot change MediaKind of an existing SmartMedia record",
                }));
            }
            project.media.insert(media.id.clone(), media.clone());
            Ok((
                DiffOp::SmartMediaUpdated {
                    old_media: existing.clone(),
                    new_media: media.clone(),
                },
                DiffOp::SmartMediaUpdated {
                    old_media: media,
                    new_media: existing,
                },
            ))
        }
        Command::UpdateLayer {
            composition_id,
            page_id,
            layer_id,
            name,
            opacity,
            transform,
            content,
        } => {
            let old_layer = {
                let page = find_page(project, &composition_id, &page_id)?;
                page.layers
                    .iter()
                    .find(|layer| layer.id == layer_id)
                    .cloned()
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "layer",
                        id: layer_id.clone(),
                    })?
            };
            if old_layer.locked {
                return Err(EngineError::LayerLocked {
                    layer_id: layer_id.clone(),
                });
            }
            let mut new_layer = old_layer.clone();
            if let Some(name) = name {
                new_layer.name = name;
            }
            if let Some(opacity) = opacity {
                new_layer.opacity = opacity;
            }
            if let Some(transform) = transform {
                new_layer.transform = transform;
            }
            if let Some(content) = content {
                new_layer.content = content;
            }
            new_layer.validate(&project.media)?;
            {
                let page = find_page_mut(project, &composition_id, &page_id)?;
                let layer = find_layer_mut(page, &layer_id)?;
                *layer = new_layer.clone();
            }
            Ok((
                DiffOp::LayerUpdated {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    old_layer: old_layer.clone(),
                    new_layer: new_layer.clone(),
                },
                DiffOp::LayerUpdated {
                    composition_id,
                    page_id,
                    layer_id,
                    old_layer: new_layer,
                    new_layer: old_layer,
                },
            ))
        }
        Command::RemoveLayer {
            composition_id,
            page_id,
            layer_id,
        } => {
            let (index, is_locked) = {
                let page = find_page(project, &composition_id, &page_id)?;
                let index = page
                    .layers
                    .iter()
                    .position(|layer| layer.id == layer_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "layer",
                        id: layer_id.clone(),
                    })?;
                let locked = page
                    .layers
                    .get(index)
                    .map(|layer| layer.locked)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "layer",
                        id: layer_id.clone(),
                    })?;
                (index, locked)
            };
            if is_locked {
                return Err(EngineError::LayerLocked {
                    layer_id: layer_id.clone(),
                });
            }
            let has_pruned_bindings = project.variable_bindings.iter().any(|binding| {
                binding.composition_id == composition_id
                    && binding.page_id == page_id
                    && binding.layer_id == layer_id
            });
            let before = has_pruned_bindings.then(|| project.clone());
            let removed_layer = {
                let page = find_page_mut(project, &composition_id, &page_id)?;
                if index >= page.layers.len() {
                    return Err(EngineError::IndexOutOfBounds {
                        index,
                        len: page.layers.len(),
                    });
                }
                page.layers.remove(index)
            };
            let inverse = if let Some(before) = before {
                project.variable_bindings.retain(|binding| {
                    !(binding.composition_id == composition_id
                        && binding.page_id == page_id
                        && binding.layer_id == layer_id)
                });
                let after = project.clone();
                DiffOp::DocumentReplaced {
                    previous: Box::new(after),
                    next: Box::new(before),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }
            } else {
                DiffOp::LayerAdded {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    index,
                    layer: removed_layer,
                }
            };
            Ok((
                DiffOp::LayerRemoved {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    index,
                    layer_id: layer_id.clone(),
                },
                inverse,
            ))
        }
        Command::RemovePage {
            composition_id,
            page_id,
        } => {
            let index = {
                let composition = project.compositions.get(&composition_id).ok_or_else(|| {
                    EngineError::NotFound {
                        kind: "composition",
                        id: composition_id.clone(),
                    }
                })?;
                match &composition.body {
                    CompositionKind::Static { pages } => {
                        let index = pages
                            .iter()
                            .position(|page| page.id == page_id)
                            .ok_or_else(|| EngineError::NotFound {
                                kind: "page",
                                id: page_id.clone(),
                            })?;
                        if pages.len() <= 1 {
                            return Err(EngineError::Doc(DocError::InvalidField {
                                field: "composition.pages",
                                reason: "cannot remove the last remaining page from a static composition",
                            }));
                        }
                        index
                    }
                    CompositionKind::Timed { timeline: _ } => {
                        return Err(EngineError::Doc(DocError::InvalidField {
                            field: "composition_id",
                            reason: "page commands require a static composition",
                        }));
                    }
                }
            };
            let has_pruned_bindings = project.variable_bindings.iter().any(|binding| {
                binding.composition_id == composition_id && binding.page_id == page_id
            });
            let before = has_pruned_bindings.then(|| project.clone());
            let removed_page = {
                let pages = find_static_pages_mut(project, &composition_id)?;
                if index >= pages.len() {
                    return Err(EngineError::IndexOutOfBounds {
                        index,
                        len: pages.len(),
                    });
                }
                pages.remove(index)
            };
            let inverse = if let Some(before) = before {
                project.variable_bindings.retain(|binding| {
                    !(binding.composition_id == composition_id && binding.page_id == page_id)
                });
                let after = project.clone();
                DiffOp::DocumentReplaced {
                    previous: Box::new(after),
                    next: Box::new(before),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }
            } else {
                DiffOp::PageAdded {
                    composition_id: composition_id.clone(),
                    index,
                    page: removed_page,
                }
            };
            Ok((
                DiffOp::PageRemoved {
                    composition_id: composition_id.clone(),
                    index,
                    page_id: page_id.clone(),
                },
                inverse,
            ))
        }
        Command::SetPageBackground {
            composition_id,
            page_id,
            background,
        } => {
            background.validate()?;
            let page = find_page_mut(project, &composition_id, &page_id)?;
            let old_background = page.background;
            page.background = background;
            Ok((
                DiffOp::PageBackgroundUpdated {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    old_background,
                    new_background: background,
                },
                DiffOp::PageBackgroundUpdated {
                    composition_id,
                    page_id,
                    old_background: background,
                    new_background: old_background,
                },
            ))
        }
        Command::AddClip {
            composition_id,
            track_id,
            clip,
        } => {
            let timeline = find_timeline_ref(project, &composition_id)?;
            let timeline_duration = timeline.duration;
            let track_kind = timeline
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .map(|track| track.kind)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            if composition_has_clip_id(project, &composition_id, &clip.id) {
                return Err(EngineError::DuplicateId {
                    kind: "clip",
                    id: clip.id.clone(),
                });
            }
            let clip_range = clip.validate_with_transcripts(
                &project.media,
                &project.transcripts,
                timeline_duration,
                track_kind,
            )?;
            let timeline = find_timeline_mut(project, &composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            for existing in &track.clips {
                let existing_range = existing.timeline_range()?;
                if existing_range.intersects(clip_range) {
                    return Err(EngineError::ClipOverlap {
                        track_id: track.id.clone(),
                        clip_id: clip.id.clone(),
                        conflicting_clip_id: existing.id.clone(),
                    });
                }
            }
            if track.clips.len() >= MAX_AUDIO_CLIPS_PER_TRACK {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "track.clips",
                    reason: "track exceeds maximum allowed clip count",
                }));
            }
            let index = track.clips.len();
            track.clips.push(clip.clone());
            Ok((
                DiffOp::ClipAdded {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    index,
                    clip: clip.clone(),
                },
                DiffOp::ClipRemoved {
                    composition_id,
                    track_id,
                    index,
                    clip,
                },
            ))
        }
        Command::UpdateClip {
            composition_id,
            track_id,
            clip_id,
            name,
            media_id,
            timeline_in,
            duration,
            source_in,
            playback_rate,
            opacity,
            transform,
        } => {
            let timeline = find_timeline_ref(project, &composition_id)?;
            let timeline_duration = timeline.duration;
            let track_kind = timeline
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .map(|track| track.kind)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            let old_clip = timeline
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            let mut new_clip = old_clip.clone();
            if let Some(name) = name {
                new_clip.name = name;
            }
            if let Some(media_id) = media_id {
                new_clip.media_id = media_id;
            }
            if let Some(timeline_in) = timeline_in {
                new_clip.timeline_in = timeline_in;
            }
            if let Some(duration) = duration {
                new_clip.duration = duration;
            }
            if let Some(source_in) = source_in {
                new_clip.source_in = source_in;
            }
            if let Some(playback_rate) = playback_rate {
                new_clip.playback_rate = playback_rate;
            }
            if let Some(opacity) = opacity {
                new_clip.opacity = opacity;
            }
            if let Some(transform) = transform {
                new_clip.transform = transform;
            }
            let new_range = new_clip.validate_with_transcripts(
                &project.media,
                &project.transcripts,
                timeline_duration,
                track_kind,
            )?;
            let timeline = find_timeline_mut(project, &composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            for existing in &track.clips {
                if existing.id == clip_id {
                    continue;
                }
                let existing_range = existing.timeline_range()?;
                if existing_range.intersects(new_range) {
                    return Err(EngineError::ClipOverlap {
                        track_id: track.id.clone(),
                        clip_id: clip_id.clone(),
                        conflicting_clip_id: existing.id.clone(),
                    });
                }
            }
            let clip = track
                .clips
                .iter_mut()
                .find(|clip| clip.id == clip_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            *clip = new_clip.clone();
            Ok((
                DiffOp::ClipUpdated {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    clip_id: clip_id.clone(),
                    old_clip: old_clip.clone(),
                    new_clip: new_clip.clone(),
                },
                DiffOp::ClipUpdated {
                    composition_id,
                    track_id,
                    clip_id,
                    old_clip: new_clip,
                    new_clip: old_clip,
                },
            ))
        }
        Command::RemoveClip {
            composition_id,
            track_id,
            clip_id,
        } => {
            let timeline = find_timeline_mut(project, &composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            let index = track
                .clips
                .iter()
                .position(|clip| clip.id == clip_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            if index >= track.clips.len() {
                return Err(EngineError::IndexOutOfBounds {
                    index,
                    len: track.clips.len(),
                });
            }
            let clip = track.clips.remove(index);
            Ok((
                DiffOp::ClipRemoved {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    index,
                    clip: clip.clone(),
                },
                DiffOp::ClipAdded {
                    composition_id,
                    track_id,
                    index,
                    clip,
                },
            ))
        }
        Command::RemoveTrack {
            composition_id,
            track_id,
        } => {
            let timeline = find_timeline_mut(project, &composition_id)?;
            let index = timeline
                .tracks
                .iter()
                .position(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            if index >= timeline.tracks.len() {
                return Err(EngineError::IndexOutOfBounds {
                    index,
                    len: timeline.tracks.len(),
                });
            }
            let track = timeline.tracks.remove(index);
            Ok((
                DiffOp::TrackRemoved {
                    composition_id: composition_id.clone(),
                    index,
                    track_id: track.id.clone(),
                },
                DiffOp::TrackAdded {
                    composition_id,
                    index,
                    track,
                },
            ))
        }
        Command::ReorderTrack {
            composition_id,
            track_id,
            to_index,
        } => {
            let timeline = find_timeline_mut(project, &composition_id)?;
            let from_index = timeline
                .tracks
                .iter()
                .position(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            let len = timeline.tracks.len();
            if to_index >= len {
                return Err(EngineError::IndexOutOfBounds {
                    index: to_index,
                    len,
                });
            }
            if from_index >= len {
                return Err(EngineError::IndexOutOfBounds {
                    index: from_index,
                    len,
                });
            }
            let moved = timeline.tracks.remove(from_index);
            timeline.tracks.insert(to_index, moved);
            Ok((
                DiffOp::TrackReordered {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    from_index,
                    to_index,
                },
                DiffOp::TrackReordered {
                    composition_id,
                    track_id,
                    from_index: to_index,
                    to_index: from_index,
                },
            ))
        }
        Command::SetTrackVisibility {
            composition_id,
            track_id,
            visible,
        } => {
            let timeline = find_timeline_mut(project, &composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == track_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "track",
                    id: track_id.clone(),
                })?;
            let old_visible = track.visible;
            track.visible = visible;
            Ok((
                DiffOp::TrackVisibilityChanged {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    old_visible,
                    new_visible: visible,
                },
                DiffOp::TrackVisibilityChanged {
                    composition_id,
                    track_id,
                    old_visible: visible,
                    new_visible: old_visible,
                },
            ))
        }
        Command::UpdateTimeline {
            composition_id,
            duration,
            frame_rate,
            background,
        } => {
            let old_timeline = find_timeline_ref(project, &composition_id)?.clone();
            let mut new_timeline = old_timeline.clone();
            if let Some(duration) = duration {
                new_timeline.duration = duration;
            }
            if let Some(frame_rate) = frame_rate {
                new_timeline.frame_rate = frame_rate;
            }
            if let Some(background) = background {
                new_timeline.background = background;
            }
            new_timeline.background.validate()?;
            new_timeline
                .frame_rate
                .validate()
                .map_err(|err| EngineError::Doc(DocError::Time(err)))?;
            if new_timeline.duration <= Ticks::ZERO {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "timeline.duration",
                    reason: "timeline duration must be strictly positive",
                }));
            }
            new_timeline.validate_with_transcripts(&project.media, &project.transcripts)?;
            for track in project.audio_tracks(&composition_id) {
                track.validate(&project.media, new_timeline.duration)?;
            }
            for shape in project.timed_shapes(&composition_id) {
                let _ = shape.validate(new_timeline.duration, &project.variables)?;
            }
            let timeline = find_timeline_mut(project, &composition_id)?;
            *timeline = new_timeline.clone();
            Ok((
                DiffOp::TimelineUpdated {
                    composition_id: composition_id.clone(),
                    old_timeline: old_timeline.clone(),
                    new_timeline: new_timeline.clone(),
                },
                DiffOp::TimelineUpdated {
                    composition_id,
                    old_timeline: new_timeline,
                    new_timeline: old_timeline,
                },
            ))
        }
        Command::AddAudioTrack {
            composition_id,
            track,
            index,
        } => {
            let timeline_duration = timeline_duration(project, &composition_id)?;
            validate_audio_track_dynamic(project, &track, timeline_duration)?;
            let existing_len = project.audio_tracks(&composition_id).len();
            if existing_len >= MAX_AUDIO_TRACKS {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "audio_tracks",
                    reason: "composition exceeds maximum allowed audio tracks",
                }));
            }
            if composition_has_track_id(project, &composition_id, &track.id) {
                return Err(EngineError::DuplicateId {
                    kind: "track",
                    id: track.id.clone(),
                });
            }
            let mut seen_clip_ids = BTreeSet::new();
            for clip in &track.clips {
                if !seen_clip_ids.insert(clip.id.as_str()) {
                    return Err(EngineError::Doc(DocError::InvalidField {
                        field: "audio_tracks",
                        reason: "duplicate clip id within audio track",
                    }));
                }
                if composition_has_clip_id(project, &composition_id, &clip.id) {
                    return Err(EngineError::DuplicateId {
                        kind: "clip",
                        id: clip.id.clone(),
                    });
                }
            }
            let insert_idx = match index {
                Some(idx) => {
                    if idx > existing_len {
                        return Err(EngineError::IndexOutOfBounds {
                            index: idx,
                            len: existing_len,
                        });
                    }
                    idx
                }
                None => existing_len,
            };
            project
                .audio_tracks
                .entry(composition_id.clone())
                .or_default()
                .insert(insert_idx, track.clone());
            Ok((
                DiffOp::AudioTrackAdded {
                    composition_id: composition_id.clone(),
                    index: insert_idx,
                    track: track.clone(),
                },
                DiffOp::AudioTrackRemoved {
                    composition_id,
                    index: insert_idx,
                    track,
                },
            ))
        }
        Command::UpdateAudioTrack {
            composition_id,
            track_id,
            name,
            gain,
            muted,
        } => {
            let timeline_duration = timeline_duration(project, &composition_id)?;
            let track_index = find_audio_track_index(project, &composition_id, &track_id)?;
            let old_track = project
                .audio_tracks(&composition_id)
                .get(track_index)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            let mut new_track = old_track.clone();
            if let Some(name) = name {
                validate_label(&name, "audio_track.name")?;
                new_track.name = name;
            }
            if let Some(gain) = gain {
                validate_audio_gain_engine(gain, "audio_track.gain")?;
                new_track.gain = gain;
            }
            if let Some(muted) = muted {
                new_track.muted = muted;
            }
            new_track.validate(&project.media, timeline_duration)?;
            let tracks = project
                .audio_tracks
                .get_mut(&composition_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            let slot = tracks
                .get_mut(track_index)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            *slot = new_track.clone();
            Ok((
                DiffOp::AudioTrackUpdated {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    old_track: old_track.clone(),
                    new_track: new_track.clone(),
                },
                DiffOp::AudioTrackUpdated {
                    composition_id,
                    track_id,
                    old_track: new_track,
                    new_track: old_track,
                },
            ))
        }
        Command::RemoveAudioTrack {
            composition_id,
            track_id,
        } => {
            let (index, removed, became_empty) = {
                let tracks = project
                    .audio_tracks
                    .get_mut(&composition_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "audio_track",
                        id: track_id.clone(),
                    })?;
                let index = tracks
                    .iter()
                    .position(|track| track.id == track_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "audio_track",
                        id: track_id.clone(),
                    })?;
                if index >= tracks.len() {
                    return Err(EngineError::IndexOutOfBounds {
                        index,
                        len: tracks.len(),
                    });
                }
                let removed = tracks.remove(index);
                (index, removed, tracks.is_empty())
            };
            if became_empty {
                let _ = project.audio_tracks.remove(&composition_id);
            }
            Ok((
                DiffOp::AudioTrackRemoved {
                    composition_id: composition_id.clone(),
                    index,
                    track: removed.clone(),
                },
                DiffOp::AudioTrackAdded {
                    composition_id,
                    index,
                    track: removed,
                },
            ))
        }
        Command::AddAudioClip {
            composition_id,
            track_id,
            clip,
        } => {
            let timeline_duration = timeline_duration(project, &composition_id)?;
            if composition_has_clip_id(project, &composition_id, &clip.id) {
                return Err(EngineError::DuplicateId {
                    kind: "clip",
                    id: clip.id.clone(),
                });
            }
            validate_audio_clip_dynamic(project, &clip, timeline_duration)?;
            let track_index = find_audio_track_index(project, &composition_id, &track_id)?;
            let clip_range = clip.timeline_range()?;
            let index = {
                let track = project
                    .audio_tracks(&composition_id)
                    .get(track_index)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "audio_track",
                        id: track_id.clone(),
                    })?;
                if track.clips.len() >= MAX_AUDIO_CLIPS_PER_TRACK {
                    return Err(EngineError::Doc(DocError::InvalidField {
                        field: "audio_tracks",
                        reason: "audio track exceeds maximum allowed clip count",
                    }));
                }
                for existing in &track.clips {
                    let existing_range = existing.timeline_range()?;
                    if existing_range.intersects(clip_range) {
                        return Err(EngineError::ClipOverlap {
                            track_id: track.id.clone(),
                            clip_id: clip.id.clone(),
                            conflicting_clip_id: existing.id.clone(),
                        });
                    }
                }
                track.clips.len()
            };
            let track = project
                .audio_tracks
                .get_mut(&composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            track.clips.push(clip.clone());
            Ok((
                DiffOp::AudioClipAdded {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    index,
                    clip: clip.clone(),
                },
                DiffOp::AudioClipRemoved {
                    composition_id,
                    track_id,
                    index,
                    clip,
                },
            ))
        }
        Command::UpdateAudioClip {
            composition_id,
            track_id,
            clip_id,
            name,
            media_id,
            timeline_in,
            duration,
            source_in,
            playback_rate,
            gain,
            muted,
        } => {
            let timeline_duration = timeline_duration(project, &composition_id)?;
            let track_index = find_audio_track_index(project, &composition_id, &track_id)?;
            let old_clip = project
                .audio_tracks(&composition_id)
                .get(track_index)
                .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            let mut new_clip = old_clip.clone();
            if let Some(name) = name {
                validate_label(&name, "audio_clip.name")?;
                new_clip.name = name;
            }
            if let Some(media_id) = media_id {
                new_clip.media_id = media_id;
            }
            if let Some(timeline_in) = timeline_in {
                new_clip.timeline_in = timeline_in;
            }
            if let Some(duration) = duration {
                new_clip.duration = duration;
            }
            if let Some(source_in) = source_in {
                new_clip.source_in = source_in;
            }
            if let Some(playback_rate) = playback_rate {
                new_clip.playback_rate = playback_rate;
            }
            if let Some(gain) = gain {
                validate_audio_gain_engine(gain, "audio_clip.gain")?;
                new_clip.gain = gain;
            }
            if let Some(muted) = muted {
                new_clip.muted = muted;
            }
            validate_audio_clip_dynamic(project, &new_clip, timeline_duration)?;
            let new_range = new_clip.timeline_range()?;
            {
                let track = project
                    .audio_tracks(&composition_id)
                    .get(track_index)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "audio_track",
                        id: track_id.clone(),
                    })?;
                for existing in &track.clips {
                    if existing.id == clip_id {
                        continue;
                    }
                    let existing_range = existing.timeline_range()?;
                    if existing_range.intersects(new_range) {
                        return Err(EngineError::ClipOverlap {
                            track_id: track.id.clone(),
                            clip_id: clip_id.clone(),
                            conflicting_clip_id: existing.id.clone(),
                        });
                    }
                }
            }
            let track = project
                .audio_tracks
                .get_mut(&composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            let clip = track
                .clips
                .iter_mut()
                .find(|clip| clip.id == clip_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            *clip = new_clip.clone();
            Ok((
                DiffOp::AudioClipUpdated {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    clip_id: clip_id.clone(),
                    old_clip: old_clip.clone(),
                    new_clip: new_clip.clone(),
                },
                DiffOp::AudioClipUpdated {
                    composition_id,
                    track_id,
                    clip_id,
                    old_clip: new_clip,
                    new_clip: old_clip,
                },
            ))
        }
        Command::RemoveAudioClip {
            composition_id,
            track_id,
            clip_id,
        } => {
            let track_index = find_audio_track_index(project, &composition_id, &track_id)?;
            let track = project
                .audio_tracks
                .get_mut(&composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or_else(|| EngineError::NotFound {
                    kind: "audio_track",
                    id: track_id.clone(),
                })?;
            let index = track
                .clips
                .iter()
                .position(|clip| clip.id == clip_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "clip",
                    id: clip_id.clone(),
                })?;
            if index >= track.clips.len() {
                return Err(EngineError::IndexOutOfBounds {
                    index,
                    len: track.clips.len(),
                });
            }
            let clip = track.clips.remove(index);
            Ok((
                DiffOp::AudioClipRemoved {
                    composition_id: composition_id.clone(),
                    track_id: track_id.clone(),
                    index,
                    clip: clip.clone(),
                },
                DiffOp::AudioClipAdded {
                    composition_id,
                    track_id,
                    index,
                    clip,
                },
            ))
        }
        Command::SetProjectTitle { title } => {
            validate_label(&title, "project.title")?;
            let old_title = std::mem::replace(&mut project.title, title.clone());
            Ok((
                DiffOp::ProjectTitleUpdated {
                    old_title: old_title.clone(),
                    new_title: title.clone(),
                },
                DiffOp::ProjectTitleUpdated {
                    old_title: title,
                    new_title: old_title,
                },
            ))
        }
        Command::UpdateDeliverable {
            deliverable_id,
            name,
            composition_id,
            format,
            width,
            height,
        } => {
            let old_deliverable = project
                .deliverables
                .get(&deliverable_id)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "deliverable",
                    id: deliverable_id.clone(),
                })?;
            let mut new_deliverable = old_deliverable.clone();
            if let Some(name) = name {
                new_deliverable.name = name;
            }
            if let Some(composition_id) = composition_id {
                new_deliverable.composition_id = composition_id;
            }
            if let Some(format) = format {
                new_deliverable.format = format;
            }
            if let Some(width) = width {
                new_deliverable.width = width;
            }
            if let Some(height) = height {
                new_deliverable.height = height;
            }
            new_deliverable.validate(&project.compositions)?;
            let _ = project
                .deliverables
                .insert(deliverable_id.clone(), new_deliverable.clone());
            Ok((
                DiffOp::DeliverableUpdated {
                    deliverable_id: deliverable_id.clone(),
                    old_deliverable: old_deliverable.clone(),
                    new_deliverable: new_deliverable.clone(),
                },
                DiffOp::DeliverableUpdated {
                    deliverable_id,
                    old_deliverable: new_deliverable,
                    new_deliverable: old_deliverable,
                },
            ))
        }
        Command::RemoveDeliverable { deliverable_id } => {
            let old_deliverable =
                project
                    .deliverables
                    .remove(&deliverable_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "deliverable",
                        id: deliverable_id.clone(),
                    })?;
            Ok((
                DiffOp::DeliverableRemoved {
                    deliverable_id: deliverable_id.clone(),
                },
                DiffOp::DeliverableCreated {
                    deliverable: old_deliverable,
                },
            ))
        }
        Command::RemoveComposition { composition_id } => {
            if !project.compositions.contains_key(&composition_id) {
                return Err(EngineError::NotFound {
                    kind: "composition",
                    id: composition_id.clone(),
                });
            }
            if project
                .deliverables
                .values()
                .any(|deliverable| deliverable.composition_id == composition_id)
            {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "composition_id",
                    reason: "cannot remove composition still referenced by a Deliverable",
                }));
            }
            let has_pruned_bindings = project
                .variable_bindings
                .iter()
                .any(|binding| binding.composition_id == composition_id);
            let has_audio_tracks = project.audio_tracks.contains_key(&composition_id);
            let has_timed_shapes = project.timed_shapes.contains_key(&composition_id);
            let before =
                (has_pruned_bindings || has_audio_tracks || has_timed_shapes).then(|| project.clone());
            let Some(composition) = project.compositions.remove(&composition_id) else {
                return Err(EngineError::NotFound {
                    kind: "composition",
                    id: composition_id.clone(),
                });
            };
            let _ = project.audio_tracks.remove(&composition_id);
            let _ = project.timed_shapes.remove(&composition_id);
            project
                .variable_bindings
                .retain(|binding| binding.composition_id != composition_id);
            let inverse = if let Some(before) = before {
                let after = project.clone();
                DiffOp::DocumentReplaced {
                    previous: Box::new(after),
                    next: Box::new(before),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }
            } else {
                DiffOp::CompositionCreated { composition }
            };
            Ok((
                DiffOp::CompositionRemoved {
                    composition_id: composition_id.clone(),
                },
                inverse,
            ))
        }
        Command::DeleteVariable { variable_id } => {
            if !project.variables.contains_key(&variable_id) {
                return Err(EngineError::NotFound {
                    kind: "variable",
                    id: variable_id.as_str().to_string(),
                });
            }
            let has_pruned_bindings = project
                .variable_bindings
                .iter()
                .any(|binding| binding.variable_id == variable_id);
            let has_pruned_timed_shapes = project.timed_shapes.values().any(|shapes| {
                shapes.iter().any(|s| {
                    s.fill_variable.as_ref() == Some(&variable_id)
                        || s.stroke_variable.as_ref() == Some(&variable_id)
                })
            });
            let before = (has_pruned_bindings || has_pruned_timed_shapes).then(|| project.clone());
            let Some(variable) = project.variables.remove(&variable_id) else {
                return Err(EngineError::NotFound {
                    kind: "variable",
                    id: variable_id.as_str().to_string(),
                });
            };
            project
                .variable_bindings
                .retain(|binding| binding.variable_id != variable_id);
            for shapes in project.timed_shapes.values_mut() {
                for s in shapes {
                    if s.fill_variable.as_ref() == Some(&variable_id) {
                        s.fill_variable = None;
                    }
                    if s.stroke_variable.as_ref() == Some(&variable_id) {
                        s.stroke_variable = None;
                    }
                }
            }
            let inverse = if let Some(before) = before {
                let after = project.clone();
                DiffOp::DocumentReplaced {
                    previous: Box::new(after),
                    next: Box::new(before),
                    previous_copy_docs: BTreeMap::new(),
                    next_copy_docs: BTreeMap::new(),
                }
            } else {
                DiffOp::VariableDefined { variable }
            };
            Ok((
                DiffOp::VariableRemoved {
                    variable_id: variable_id.clone(),
                },
                inverse,
            ))
        }
        Command::AddShapeLayer {
            composition_id,
            page_id,
            layer_id,
            name,
            visible,
            locked,
            opacity,
            transform,
            shape,
            index,
        } => {
            let layer = Layer {
                id: layer_id.clone(),
                name,
                visible,
                locked,
                opacity,
                transform,
                content: LayerKind::Shape(shape),
            };
            layer.validate(&project.media)?;
            let page = find_page_mut(project, &composition_id, &page_id)?;
            if page.layers.iter().any(|existing| existing.id == layer.id) {
                return Err(EngineError::DuplicateId {
                    kind: "layer",
                    id: layer.id,
                });
            }
            let insert_at = match index {
                Some(i) if i <= page.layers.len() => i,
                Some(i) => {
                    return Err(EngineError::IndexOutOfBounds {
                        index: i,
                        len: page.layers.len(),
                    });
                }
                None => page.layers.len(),
            };
            page.layers.insert(insert_at, layer.clone());
            Ok((
                DiffOp::LayerAdded {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    index: insert_at,
                    layer,
                },
                DiffOp::LayerRemoved {
                    composition_id,
                    page_id,
                    index: insert_at,
                    layer_id,
                },
            ))
        }
        Command::UpdateShapeLayer {
            composition_id,
            page_id,
            layer_id,
            geometry,
            fill,
            stroke,
            corner_radius,
        } => {
            let old_layer = {
                let page = find_page(project, &composition_id, &page_id)?;
                page.layers
                    .iter()
                    .find(|layer| layer.id == layer_id)
                    .cloned()
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "layer",
                        id: layer_id.clone(),
                    })?
            };
            if old_layer.locked {
                return Err(EngineError::LayerLocked {
                    layer_id: layer_id.clone(),
                });
            }
            let mut new_layer = old_layer.clone();
            let LayerKind::Shape(ref mut shape) = new_layer.content else {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "command.layer_id",
                    reason: "update_shape_layer requires a Shape layer target",
                }));
            };
            apply_shape_patch(shape, geometry, fill, stroke, corner_radius)?;
            new_layer.validate(&project.media)?;
            {
                let page = find_page_mut(project, &composition_id, &page_id)?;
                let layer = find_layer_mut(page, &layer_id)?;
                *layer = new_layer.clone();
            }
            Ok((
                DiffOp::LayerUpdated {
                    composition_id: composition_id.clone(),
                    page_id: page_id.clone(),
                    layer_id: layer_id.clone(),
                    old_layer: old_layer.clone(),
                    new_layer: new_layer.clone(),
                },
                DiffOp::LayerUpdated {
                    composition_id,
                    page_id,
                    layer_id,
                    old_layer: new_layer,
                    new_layer: old_layer,
                },
            ))
        }
        Command::AddTimedShape {
            composition_id,
            shape_layer,
            index,
        } => {
            let duration = timeline_duration(project, &composition_id)?;
            let _ = shape_layer.validate(duration, &project.variables)?;
            let existing = project.timed_shapes(&composition_id);
            if existing.len() >= MAX_TIMED_SHAPES_PER_COMPOSITION {
                return Err(EngineError::Doc(DocError::InvalidField {
                    field: "timed_shapes",
                    reason: "composition exceeds maximum allowed timed shape layers",
                }));
            }
            if existing.iter().any(|s| s.id == shape_layer.id) {
                return Err(EngineError::DuplicateId {
                    kind: "timed_shape",
                    id: shape_layer.id,
                });
            }
            let insert_at = match index {
                Some(i) if i <= existing.len() => i,
                Some(i) => {
                    return Err(EngineError::IndexOutOfBounds {
                        index: i,
                        len: existing.len(),
                    });
                }
                None => existing.len(),
            };
            project
                .timed_shapes
                .entry(composition_id.clone())
                .or_default()
                .insert(insert_at, shape_layer.clone());
            Ok((
                DiffOp::TimedShapeAdded {
                    composition_id: composition_id.clone(),
                    index: insert_at,
                    shape_layer: shape_layer.clone(),
                },
                DiffOp::TimedShapeRemoved {
                    composition_id,
                    index: insert_at,
                    shape_layer,
                },
            ))
        }
        Command::UpdateTimedShape {
            composition_id,
            shape_id,
            name,
            timeline_in,
            duration,
            visible,
            opacity,
            transform,
            geometry,
            fill,
            stroke,
            corner_radius,
            fill_variable,
            stroke_variable,
        } => {
            let tl_duration = timeline_duration(project, &composition_id)?;
            let old_shape = project
                .timed_shapes(&composition_id)
                .iter()
                .find(|s| s.id == shape_id)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                })?;
            if old_shape.locked {
                return Err(EngineError::LayerLocked {
                    layer_id: shape_id.clone(),
                });
            }
            let mut new_shape = old_shape.clone();
            if let Some(n) = name {
                new_shape.name = n;
            }
            if let Some(t_in) = timeline_in {
                new_shape.timeline_in = t_in;
            }
            if let Some(dur) = duration {
                new_shape.duration = dur;
            }
            if let Some(vis) = visible {
                new_shape.visible = vis;
            }
            if let Some(op) = opacity {
                new_shape.opacity = op;
            }
            if let Some(tr) = transform {
                new_shape.transform = tr;
            }
            apply_shape_patch(&mut new_shape.shape, geometry, fill, stroke, corner_radius)?;
            if let Some(fv) = fill_variable {
                match fv {
                    VariableBindingUpdate::Set { variable_id } => {
                        new_shape.fill_variable = Some(variable_id);
                    }
                    VariableBindingUpdate::Clear => {
                        new_shape.fill_variable = None;
                    }
                }
            }
            if let Some(sv) = stroke_variable {
                match sv {
                    VariableBindingUpdate::Set { variable_id } => {
                        new_shape.stroke_variable = Some(variable_id);
                    }
                    VariableBindingUpdate::Clear => {
                        new_shape.stroke_variable = None;
                    }
                }
            }
            let _ = new_shape.validate(tl_duration, &project.variables)?;
            let shapes = project.timed_shapes.get_mut(&composition_id).ok_or_else(|| {
                EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                }
            })?;
            let target = shapes
                .iter_mut()
                .find(|s| s.id == shape_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                })?;
            *target = new_shape.clone();
            Ok((
                DiffOp::TimedShapeUpdated {
                    composition_id: composition_id.clone(),
                    shape_id: shape_id.clone(),
                    old_shape: old_shape.clone(),
                    new_shape: new_shape.clone(),
                },
                DiffOp::TimedShapeUpdated {
                    composition_id,
                    shape_id,
                    old_shape: new_shape,
                    new_shape: old_shape,
                },
            ))
        }
        Command::RemoveTimedShape {
            composition_id,
            shape_id,
        } => {
            let _ = timeline_duration(project, &composition_id)?;
            let (index, is_locked) = {
                let shapes = project.timed_shapes(&composition_id);
                let index = shapes
                    .iter()
                    .position(|s| s.id == shape_id)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "timed_shape",
                        id: shape_id.clone(),
                    })?;
                let locked = shapes
                    .get(index)
                    .map(|s| s.locked)
                    .ok_or_else(|| EngineError::NotFound {
                        kind: "timed_shape",
                        id: shape_id.clone(),
                    })?;
                (index, locked)
            };
            if is_locked {
                return Err(EngineError::LayerLocked {
                    layer_id: shape_id.clone(),
                });
            }
            let (removed, became_empty) = {
                let shapes = project.timed_shapes.get_mut(&composition_id).ok_or_else(|| {
                    EngineError::NotFound {
                        kind: "timed_shape",
                        id: shape_id.clone(),
                    }
                })?;
                if index >= shapes.len() {
                    return Err(EngineError::IndexOutOfBounds {
                        index,
                        len: shapes.len(),
                    });
                }
                let removed = shapes.remove(index);
                (removed, shapes.is_empty())
            };
            if became_empty {
                let _ = project.timed_shapes.remove(&composition_id);
            }
            Ok((
                DiffOp::TimedShapeRemoved {
                    composition_id: composition_id.clone(),
                    index,
                    shape_layer: removed.clone(),
                },
                DiffOp::TimedShapeAdded {
                    composition_id,
                    index,
                    shape_layer: removed,
                },
            ))
        }
        Command::SetTimedShapeLock {
            composition_id,
            shape_id,
            locked,
        } => {
            let _ = timeline_duration(project, &composition_id)?;
            let old_shape = project
                .timed_shapes(&composition_id)
                .iter()
                .find(|s| s.id == shape_id)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                })?;
            let mut new_shape = old_shape.clone();
            new_shape.locked = locked;
            let shapes = project
                .timed_shapes
                .get_mut(&composition_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                })?;
            let target = shapes
                .iter_mut()
                .find(|s| s.id == shape_id)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "timed_shape",
                    id: shape_id.clone(),
                })?;
            *target = new_shape.clone();
            Ok((
                DiffOp::TimedShapeUpdated {
                    composition_id: composition_id.clone(),
                    shape_id: shape_id.clone(),
                    old_shape: old_shape.clone(),
                    new_shape: new_shape.clone(),
                },
                DiffOp::TimedShapeUpdated {
                    composition_id,
                    shape_id,
                    old_shape: new_shape,
                    new_shape: old_shape,
                },
            ))
        }
    }
}

fn apply_diff_op(
    project: &mut Project,
    copy_docs: &mut BTreeMap<String, String>,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
    op: &DiffOp,
) -> Result<(), EngineError> {
    op.validate()?;

    match op {
        DiffOp::CompositionCreated { composition } => {
            if project.compositions.contains_key(&composition.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CompositionCreated: composition id already exists",
                });
            }
            composition.validate_with_transcripts(&project.media, &project.transcripts)?;
            project
                .compositions
                .insert(composition.id.clone(), composition.clone());
            Ok(())
        }
        DiffOp::CompositionRemoved { composition_id } => {
            if project
                .deliverables
                .values()
                .any(|d| d.composition_id == *composition_id)
            {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CompositionRemoved while still referenced by a Deliverable",
                });
            }
            if project.compositions.remove(composition_id).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CompositionRemoved: composition not found",
                });
            }
            let _ = project.audio_tracks.remove(composition_id);
            let _ = project.timed_shapes.remove(composition_id);
            project
                .variable_bindings
                .retain(|binding| binding.composition_id != *composition_id);
            Ok(())
        }
        DiffOp::DeliverableCreated { deliverable } => {
            if project.deliverables.contains_key(&deliverable.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay DeliverableCreated: deliverable id already exists",
                });
            }
            deliverable.validate(&project.compositions)?;
            project
                .deliverables
                .insert(deliverable.id.clone(), deliverable.clone());
            Ok(())
        }
        DiffOp::DeliverableRemoved { deliverable_id } => {
            if project.deliverables.remove(deliverable_id).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay DeliverableRemoved: deliverable not found",
                });
            }
            Ok(())
        }
        DiffOp::DeliverableRenamed {
            deliverable_id,
            old_name,
            new_name,
        } => {
            let deliverable = project.deliverables.get_mut(deliverable_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay DeliverableRenamed: deliverable not found",
                },
            )?;
            if deliverable.name != *old_name {
                return Err(EngineError::CorruptHistory {
                    reason: "deliverable name diverged from undo history",
                });
            }
            deliverable.name = new_name.clone();
            Ok(())
        }
        DiffOp::PageRenamed {
            composition_id,
            page_id,
            old_name,
            new_name,
        } => {
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay PageRenamed: composition or page not found",
                }
            })?;
            if page.name != *old_name {
                return Err(EngineError::CorruptHistory {
                    reason: "page name diverged from undo history",
                });
            }
            page.name = new_name.clone();
            Ok(())
        }
        DiffOp::PageAdded {
            composition_id,
            index,
            page,
        } => {
            page.validate(&project.media)?;
            let pages = find_static_pages_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay PageAdded: static composition not found",
                }
            })?;
            if pages.len() >= MAX_STATIC_PAGES {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageAdded: exceeds MAX_STATIC_PAGES",
                });
            }
            if *index > pages.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageAdded: insertion index out of bounds",
                });
            }
            if pages.iter().any(|existing| existing.id == page.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageAdded: page id already exists",
                });
            }
            pages.insert(*index, page.clone());
            Ok(())
        }
        DiffOp::PageRemoved {
            composition_id,
            index,
            page_id,
        } => {
            {
                let pages = find_static_pages_mut(project, composition_id).map_err(|_| {
                    EngineError::CorruptHistory {
                        reason: "cannot replay PageRemoved: static composition not found",
                    }
                })?;
                if pages.len() <= 1 {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay PageRemoved: static composition must retain at least one page",
                    });
                }
                let Some(existing) = pages.get(*index) else {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay PageRemoved: index out of bounds",
                    });
                };
                if existing.id != *page_id {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay PageRemoved: page id at index diverged",
                    });
                }
                let _ = pages.remove(*index);
            }
            project.variable_bindings.retain(|binding| {
                !(binding.composition_id == *composition_id && binding.page_id == *page_id)
            });
            Ok(())
        }
        DiffOp::PageReordered {
            composition_id,
            page_id,
            from_index,
            to_index,
        } => {
            let pages = find_static_pages_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay PageReordered: static composition not found",
                }
            })?;
            if *from_index >= pages.len() || *to_index >= pages.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageReordered: index out of bounds",
                });
            }
            let Some(existing) = pages.get(*from_index) else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageReordered: source index out of bounds",
                });
            };
            if existing.id != *page_id {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageReordered: page id at source index diverged",
                });
            }
            let moved = pages.remove(*from_index);
            pages.insert(*to_index, moved);
            Ok(())
        }
        DiffOp::LayerAdded {
            composition_id,
            page_id,
            index,
            layer,
        } => {
            layer.validate(&project.media)?;
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerAdded: composition or page not found",
                }
            })?;
            if *index > page.layers.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerAdded: insertion index out of bounds",
                });
            }
            if page.layers.iter().any(|existing| existing.id == layer.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerAdded: layer id already exists",
                });
            }
            page.layers.insert(*index, layer.clone());
            Ok(())
        }
        DiffOp::LayerRemoved {
            composition_id,
            page_id,
            index,
            layer_id,
        } => {
            {
                let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                    EngineError::CorruptHistory {
                        reason: "cannot replay LayerRemoved: composition or page not found",
                    }
                })?;
                let Some(existing) = page.layers.get(*index) else {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay LayerRemoved: index out of bounds",
                    });
                };
                if existing.id != *layer_id {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay LayerRemoved: layer id at index diverged",
                    });
                }
                let _ = page.layers.remove(*index);
            }
            project.variable_bindings.retain(|binding| {
                !(binding.composition_id == *composition_id
                    && binding.page_id == *page_id
                    && binding.layer_id == *layer_id)
            });
            Ok(())
        }
        DiffOp::LayerTransformed {
            composition_id,
            page_id,
            layer_id,
            old_transform,
            new_transform,
        } => {
            new_transform.validate()?;
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerTransformed: composition or page not found",
                }
            })?;
            let layer =
                find_layer_mut(page, layer_id).map_err(|_| EngineError::CorruptHistory {
                    reason: "cannot replay LayerTransformed: layer not found",
                })?;
            if layer.transform != *old_transform {
                return Err(EngineError::CorruptHistory {
                    reason: "layer transform diverged from undo history",
                });
            }
            layer.transform = *new_transform;
            Ok(())
        }
        DiffOp::LayerReordered {
            composition_id,
            page_id,
            layer_id,
            from_index,
            to_index,
        } => {
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerReordered: composition or page not found",
                }
            })?;
            let len = page.layers.len();
            if *from_index >= len || *to_index >= len {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerReordered: index out of bounds",
                });
            }
            let Some(existing) = page.layers.get(*from_index) else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerReordered: source index out of bounds",
                });
            };
            if existing.id != *layer_id {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerReordered: layer id at source index diverged",
                });
            }
            let moved = page.layers.remove(*from_index);
            page.layers.insert(*to_index, moved);
            Ok(())
        }
        DiffOp::LayerVisibilityChanged {
            composition_id,
            page_id,
            layer_id,
            old_visible,
            new_visible,
        } => {
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerVisibilityChanged: composition or page not found",
                }
            })?;
            let layer =
                find_layer_mut(page, layer_id).map_err(|_| EngineError::CorruptHistory {
                    reason: "cannot replay LayerVisibilityChanged: layer not found",
                })?;
            if layer.visible != *old_visible {
                return Err(EngineError::CorruptHistory {
                    reason: "layer visibility diverged from undo history",
                });
            }
            layer.visible = *new_visible;
            Ok(())
        }
        DiffOp::LayerLockChanged {
            composition_id,
            page_id,
            layer_id,
            old_locked,
            new_locked,
        } => {
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerLockChanged: composition or page not found",
                }
            })?;
            let layer =
                find_layer_mut(page, layer_id).map_err(|_| EngineError::CorruptHistory {
                    reason: "cannot replay LayerLockChanged: layer not found",
                })?;
            if layer.locked != *old_locked {
                return Err(EngineError::CorruptHistory {
                    reason: "layer lock state diverged from undo history",
                });
            }
            layer.locked = *new_locked;
            Ok(())
        }
        DiffOp::DocumentReplaced {
            previous,
            next,
            previous_copy_docs,
            next_copy_docs,
        } => {
            previous.validate()?;
            next.validate()?;
            if !projects_match_ignoring_updated_at(project, previous) {
                return Err(EngineError::CorruptHistory {
                    reason: "document state diverged from undo history",
                });
            }
            for (path, expected_old) in previous_copy_docs {
                if copy_docs.get(path) != Some(expected_old) {
                    return Err(EngineError::CorruptHistory {
                        reason: "copy doc state diverged from undo history",
                    });
                }
            }
            for path in next_copy_docs.keys() {
                if !previous_copy_docs.contains_key(path) && copy_docs.contains_key(path) {
                    return Err(EngineError::CorruptHistory {
                        reason: "copy doc state diverged from undo history",
                    });
                }
            }

            let mut updated_copy_docs = copy_docs.clone();
            for path in previous_copy_docs.keys() {
                if !next_copy_docs.contains_key(path) {
                    let _ = updated_copy_docs.remove(path);
                }
            }
            for (path, new_content) in next_copy_docs {
                updated_copy_docs.insert(path.clone(), new_content.clone());
            }
            validate_copy_docs_consistency(next, &updated_copy_docs)?;

            *project = (**next).clone();
            *copy_docs = updated_copy_docs;
            Ok(())
        }
        DiffOp::CopyDocCreated {
            deliverable_id,
            copy_doc,
            content,
        } => {
            copy_doc.validate()?;
            validate_copy_doc_content(content)?;
            if copy_docs.len() >= MAX_COPY_DOCS_PER_PROJECT {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocCreated: project copy doc limit exceeded",
                });
            }
            if copy_docs.contains_key(&copy_doc.path) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocCreated: copy doc path already exists",
                });
            }
            let deliverable = project.deliverables.get_mut(deliverable_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocCreated: deliverable not found",
                },
            )?;
            if deliverable.copy_docs.len() >= MAX_COPY_DOCS_PER_DELIVERABLE {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocCreated: deliverable copy doc limit exceeded",
                });
            }
            if deliverable
                .copy_docs
                .iter()
                .any(|existing| existing.id == copy_doc.id || existing.path == copy_doc.path)
            {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocCreated: copy doc already exists",
                });
            }
            deliverable.copy_docs.push(copy_doc.clone());
            copy_docs.insert(copy_doc.path.clone(), content.clone());
            Ok(())
        }
        DiffOp::CopyDocRemoved {
            deliverable_id,
            copy_doc_id,
            path,
        } => {
            let deliverable = project.deliverables.get_mut(deliverable_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocRemoved: deliverable not found",
                },
            )?;
            let Some(pos) = deliverable
                .copy_docs
                .iter()
                .position(|existing| existing.id == *copy_doc_id)
            else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocRemoved: copy doc not found",
                });
            };
            let matches_path = deliverable
                .copy_docs
                .get(pos)
                .is_some_and(|existing| existing.path == *path);
            if !matches_path {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocRemoved: copy doc path diverged",
                });
            }
            let _ = deliverable.copy_docs.remove(pos);
            if copy_docs.remove(path).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay CopyDocRemoved: copy doc content missing",
                });
            }
            Ok(())
        }
        DiffOp::CompositionResized {
            composition_id,
            old_dimensions,
            new_dimensions,
        } => {
            let composition = project.compositions.get_mut(composition_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay CompositionResized: composition not found",
                },
            )?;
            match (&mut composition.body, old_dimensions, new_dimensions) {
                (
                    CompositionKind::Static { pages },
                    CompositionDimensions::Static { pages: old_pages },
                    CompositionDimensions::Static { pages: new_pages },
                ) => {
                    if pages.len() != old_pages.len() || pages.len() != new_pages.len() {
                        return Err(EngineError::CorruptHistory {
                            reason: "composition page count diverged from undo history",
                        });
                    }
                    for ((page, old_p), new_p) in
                        pages.iter().zip(old_pages.iter()).zip(new_pages.iter())
                    {
                        if page.id != old_p.page_id
                            || page.id != new_p.page_id
                            || page.width != old_p.width
                            || page.height != old_p.height
                        {
                            return Err(EngineError::CorruptHistory {
                                reason: "composition page dimensions diverged from undo history",
                            });
                        }
                    }
                    for (page, new_p) in pages.iter_mut().zip(new_pages.iter()) {
                        page.width = new_p.width;
                        page.height = new_p.height;
                    }
                    Ok(())
                }
                (
                    CompositionKind::Timed { timeline },
                    CompositionDimensions::Timed {
                        width: old_w,
                        height: old_h,
                    },
                    CompositionDimensions::Timed {
                        width: new_w,
                        height: new_h,
                    },
                ) => {
                    if timeline.width != *old_w || timeline.height != *old_h {
                        return Err(EngineError::CorruptHistory {
                            reason: "timeline dimensions diverged from undo history",
                        });
                    }
                    timeline.width = *new_w;
                    timeline.height = *new_h;
                    Ok(())
                }
                (
                    CompositionKind::Static { pages: _ } | CompositionKind::Timed { timeline: _ },
                    CompositionDimensions::Static { .. } | CompositionDimensions::Timed { .. },
                    CompositionDimensions::Static { .. } | CompositionDimensions::Timed { .. },
                ) => Err(EngineError::CorruptHistory {
                    reason: "composition kind diverged from undo history",
                }),
            }
        }
        DiffOp::ProjectExtUpdated {
            namespace,
            old_value,
            new_value,
        } => {
            if project.ext.get(namespace) != old_value.as_ref() {
                return Err(EngineError::CorruptHistory {
                    reason: "project ext entry diverged from undo history",
                });
            }
            match new_value {
                Some(val) => {
                    project.ext.insert(namespace.clone(), val.clone());
                }
                None => {
                    let _ = project.ext.remove(namespace);
                }
            }
            Ok(())
        }
        DiffOp::VariableDefined { variable } => {
            variable.validate()?;
            if project.variables.contains_key(&variable.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay VariableDefined: variable id already exists",
                });
            }
            project
                .variables
                .insert(variable.id.clone(), variable.clone());
            Ok(())
        }
        DiffOp::VariableRemoved { variable_id } => {
            if project.variables.remove(variable_id).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay VariableRemoved: variable not found",
                });
            }
            project
                .variable_bindings
                .retain(|binding| binding.variable_id != *variable_id);
            for shapes in project.timed_shapes.values_mut() {
                for s in shapes {
                    if s.fill_variable.as_ref() == Some(variable_id) {
                        s.fill_variable = None;
                    }
                    if s.stroke_variable.as_ref() == Some(variable_id) {
                        s.stroke_variable = None;
                    }
                }
            }
            Ok(())
        }
        DiffOp::VariableUpdated {
            variable_id,
            old_value,
            new_value,
            old_ext,
            new_ext,
        } => {
            new_value.validate()?;
            validate_ext_map(new_ext, "variable.ext", DEFAULT_MAX_JSON_DEPTH)?;
            let existing =
                project
                    .variables
                    .get_mut(variable_id)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay VariableUpdated: variable not found",
                    })?;
            if existing.value != *old_value || existing.ext != *old_ext {
                return Err(EngineError::CorruptHistory {
                    reason: "variable state diverged from undo history",
                });
            }
            existing.value = new_value.clone();
            existing.ext = new_ext.clone();
            Ok(())
        }
        DiffOp::LayerVariableBound {
            composition_id,
            page_id,
            layer_id,
            property,
            old_variable_id,
            new_variable_id,
        } => {
            let current = project.layer_binding(composition_id, page_id, layer_id, *property);
            if current != old_variable_id.as_ref() {
                return Err(EngineError::CorruptHistory {
                    reason: "layer variable binding diverged from undo history",
                });
            }
            let _ = project.set_layer_binding(
                composition_id.clone(),
                page_id.clone(),
                layer_id.clone(),
                *property,
                new_variable_id.clone(),
            );
            Ok(())
        }
        DiffOp::CopyDocUpdated {
            path,
            old_content,
            new_content,
        } => {
            if copy_docs.get(path) != old_content.as_ref() {
                return Err(EngineError::CorruptHistory {
                    reason: "Copy Doc content diverged from undo history",
                });
            }
            match new_content {
                Some(content) => {
                    if !copy_docs.contains_key(path) && copy_docs.len() >= MAX_COPY_DOCS_PER_PROJECT
                    {
                        return Err(EngineError::Doc(DocError::InvalidField {
                            field: "copy_docs",
                            reason: "project exceeds maximum allowed Copy Docs (256)",
                        }));
                    }
                    copy_docs.insert(path.clone(), content.clone());
                }
                None => {
                    let _ = copy_docs.remove(path);
                }
            }
            Ok(())
        }
        DiffOp::TranscriptRegistered { transcript } => {
            if project.transcripts.contains_key(&transcript.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TranscriptRegistered: transcript id already exists",
                });
            }
            transcript.validate(&project.media)?;
            project
                .transcripts
                .insert(transcript.id.clone(), transcript.clone());
            Ok(())
        }
        DiffOp::TranscriptRemoved { transcript_id } => {
            if project.transcripts.remove(transcript_id).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TranscriptRemoved: transcript not found",
                });
            }
            let _ = transcript_docs.remove(transcript_id);
            Ok(())
        }
        DiffOp::TranscriptDocsUpdated { updates } => {
            let mut staged: Vec<(String, Option<TranscriptDocument>)> =
                Vec::with_capacity(updates.len());
            for (transcript_id, delta) in updates {
                let next_doc = delta
                    .apply(transcript_docs.get(transcript_id))
                    .map_err(|_| EngineError::CorruptHistory {
                        reason: "transcript document state diverged from undo history",
                    })?;
                if let Some(ref doc) = next_doc {
                    doc.validate()?;
                }
                staged.push((transcript_id.clone(), next_doc));
            }
            for (transcript_id, next_doc) in staged {
                match next_doc {
                    Some(doc) => {
                        transcript_docs.insert(transcript_id, doc);
                    }
                    None => {
                        let _ = transcript_docs.remove(&transcript_id);
                    }
                }
            }
            Ok(())
        }
        DiffOp::TrackAdded {
            composition_id,
            index,
            track,
        } => {
            let timeline_duration = find_timeline_mut(project, composition_id)
                .map_err(|_| EngineError::CorruptHistory {
                    reason: "cannot replay TrackAdded: timed composition not found",
                })?
                .duration;
            track.validate_with_transcripts(
                &project.media,
                &project.transcripts,
                timeline_duration,
            )?;
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TrackAdded: timed composition not found",
                }
            })?;
            if *index > timeline.tracks.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackAdded: insertion index out of bounds",
                });
            }
            if timeline
                .tracks
                .iter()
                .any(|existing| existing.id == track.id)
            {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackAdded: track id already exists",
                });
            }
            timeline.tracks.insert(*index, track.clone());
            Ok(())
        }
        DiffOp::TrackRemoved {
            composition_id,
            index,
            track_id,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TrackRemoved: timed composition not found",
                }
            })?;
            let Some(existing) = timeline.tracks.get(*index) else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackRemoved: index out of bounds",
                });
            };
            if existing.id != *track_id {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackRemoved: track id at index diverged",
                });
            }
            let _ = timeline.tracks.remove(*index);
            Ok(())
        }
        DiffOp::ClipTrimmed {
            composition_id,
            track_id,
            clip_id,
            old_timeline_in,
            old_duration,
            old_source_in,
            new_timeline_in,
            new_duration,
            new_source_in,
        } => replay_clip_trimmed(
            project,
            &ClipTrimmedReplay {
                composition_id,
                track_id,
                clip_id,
                old_timeline_in: *old_timeline_in,
                old_duration: *old_duration,
                old_source_in: *old_source_in,
                new_timeline_in: *new_timeline_in,
                new_duration: *new_duration,
                new_source_in: *new_source_in,
            },
        ),
        DiffOp::ClipSplit {
            composition_id,
            track_id,
            clip_id,
            clip_index,
            old_duration,
            left_duration,
            right_clip,
        } => replay_clip_split(
            project,
            &ClipSplitReplay {
                composition_id,
                track_id,
                clip_id,
                clip_index: *clip_index,
                old_duration: *old_duration,
                left_duration: *left_duration,
                right_clip,
            },
        ),
        DiffOp::ClipSplitReverted {
            composition_id,
            track_id,
            clip_id,
            clip_index,
            left_duration,
            restored_duration,
            right_clip_id,
        } => replay_clip_split_reverted(
            project,
            &ClipSplitRevertedReplay {
                composition_id,
                track_id,
                clip_id,
                clip_index: *clip_index,
                left_duration: *left_duration,
                restored_duration: *restored_duration,
                right_clip_id,
            },
        ),
        DiffOp::ClipMoved {
            composition_id,
            from_track_id,
            from_index,
            to_track_id,
            to_index,
            clip_id,
            old_timeline_in,
            new_timeline_in,
        } => replay_clip_moved(
            project,
            &ClipMovedReplay {
                composition_id,
                from_track_id,
                from_index: *from_index,
                to_track_id,
                to_index: *to_index,
                clip_id,
                old_timeline_in: *old_timeline_in,
                new_timeline_in: *new_timeline_in,
            },
        ),
        DiffOp::TimelineRippleApplied {
            composition_id,
            removed_range: _,
            track_transitions,
            audio_track_transitions,
            timed_shape_transitions,
        } => replay_timeline_ripple_applied(
            project,
            composition_id,
            track_transitions,
            audio_track_transitions,
            timed_shape_transitions,
        ),
        DiffOp::TranscriptCutApplied {
            composition_id,
            transcript_id,
            removed_ranges,
            transcript_removed_ranges,
            old_timeline_duration,
            new_timeline_duration,
            track_deltas,
            audio_track_deltas,
            timed_shape_transitions,
            old_transcript_asset,
            new_transcript_asset,
            removed_words,
            reverted,
        } => replay_transcript_cut_applied(
            project,
            transcript_docs,
            &TranscriptCutReplay {
                composition_id,
                transcript_id,
                removed_ranges,
                transcript_removed_ranges,
                old_timeline_duration: *old_timeline_duration,
                new_timeline_duration: *new_timeline_duration,
                track_deltas,
                audio_track_deltas,
                timed_shape_transitions,
                old_transcript_asset,
                new_transcript_asset,
                removed_words,
                reverted: *reverted,
            },
        ),
        DiffOp::SmartMediaAdded { media } => {
            media.validate()?;
            if project.media.contains_key(&media.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay SmartMediaAdded: smart media id already exists",
                });
            }
            project.media.insert(media.id.clone(), media.clone());
            Ok(())
        }
        DiffOp::SmartMediaRemoved { media_id } => {
            if project.media.remove(media_id).is_none() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay SmartMediaRemoved: smart media record not found",
                });
            }
            Ok(())
        }
        DiffOp::SmartMediaUpdated {
            old_media,
            new_media,
        } => {
            let existing =
                project
                    .media
                    .get_mut(&old_media.id)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay SmartMediaUpdated: smart media record not found",
                    })?;
            if existing != old_media {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay SmartMediaUpdated: current smart media record diverged",
                });
            }
            *existing = new_media.clone();
            Ok(())
        }
        DiffOp::LayerUpdated {
            composition_id,
            page_id,
            layer_id,
            old_layer,
            new_layer,
        } => {
            new_layer.validate(&project.media)?;
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay LayerUpdated: composition or page not found",
                }
            })?;
            let layer =
                find_layer_mut(page, layer_id).map_err(|_| EngineError::CorruptHistory {
                    reason: "cannot replay LayerUpdated: layer not found",
                })?;
            if layer != old_layer {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay LayerUpdated: current layer state diverged",
                });
            }
            *layer = new_layer.clone();
            Ok(())
        }
        DiffOp::PageBackgroundUpdated {
            composition_id,
            page_id,
            old_background,
            new_background,
        } => {
            let page = find_page_mut(project, composition_id, page_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay PageBackgroundUpdated: composition or page not found",
                }
            })?;
            if page.background != *old_background {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay PageBackgroundUpdated: background diverged",
                });
            }
            page.background = *new_background;
            Ok(())
        }
        DiffOp::ClipAdded {
            composition_id,
            track_id,
            index,
            clip,
        } => {
            let timeline = find_timeline_ref(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: timed composition not found",
                }
            })?;
            let timeline_duration = timeline.duration;
            let track_kind = timeline
                .tracks
                .iter()
                .find(|track| track.id == *track_id)
                .map(|track| track.kind)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: track not found",
                })?;
            if composition_has_clip_id(project, composition_id, &clip.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: clip id already exists",
                });
            }
            let clip_range = clip.validate_with_transcripts(
                &project.media,
                &project.transcripts,
                timeline_duration,
                track_kind,
            )?;
            {
                let track = timeline
                    .tracks
                    .iter()
                    .find(|track| track.id == *track_id)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay ClipAdded: track not found",
                    })?;
                for existing in &track.clips {
                    let existing_range = existing.timeline_range()?;
                    if existing_range.intersects(clip_range) {
                        return Err(EngineError::CorruptHistory {
                            reason: "cannot replay ClipAdded: clip overlaps existing clip",
                        });
                    }
                }
            }
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: timed composition not found",
                }
            })?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == *track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: track not found",
                })?;
            if *index > track.clips.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ClipAdded: insertion index out of bounds",
                });
            }
            track.clips.insert(*index, clip.clone());
            Ok(())
        }
        DiffOp::ClipUpdated {
            composition_id,
            track_id,
            clip_id,
            old_clip,
            new_clip,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay ClipUpdated: timed composition not found",
                }
            })?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == *track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipUpdated: track not found",
                })?;
            let clip = track
                .clips
                .iter_mut()
                .find(|clip| clip.id == *clip_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipUpdated: clip not found",
                })?;
            if clip != old_clip {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ClipUpdated: current clip state diverged",
                });
            }
            *clip = new_clip.clone();
            Ok(())
        }
        DiffOp::ClipRemoved {
            composition_id,
            track_id,
            index,
            clip,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay ClipRemoved: timed composition not found",
                }
            })?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == *track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay ClipRemoved: track not found",
                })?;
            let Some(existing) = track.clips.get(*index) else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ClipRemoved: index out of bounds",
                });
            };
            if existing != clip {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ClipRemoved: clip at index diverged",
                });
            }
            let _ = track.clips.remove(*index);
            Ok(())
        }
        DiffOp::TrackReordered {
            composition_id,
            track_id,
            from_index,
            to_index,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TrackReordered: timed composition not found",
                }
            })?;
            let len = timeline.tracks.len();
            if *from_index >= len || *to_index >= len {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackReordered: index out of bounds",
                });
            }
            let matches = timeline
                .tracks
                .get(*from_index)
                .is_some_and(|track| track.id == *track_id);
            if !matches {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackReordered: track id at source index diverged",
                });
            }
            let moved = timeline.tracks.remove(*from_index);
            timeline.tracks.insert(*to_index, moved);
            Ok(())
        }
        DiffOp::TrackVisibilityChanged {
            composition_id,
            track_id,
            old_visible,
            new_visible,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TrackVisibilityChanged: timed composition not found",
                }
            })?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|track| track.id == *track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TrackVisibilityChanged: track not found",
                })?;
            if track.visible != *old_visible {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TrackVisibilityChanged: visibility diverged",
                });
            }
            track.visible = *new_visible;
            Ok(())
        }
        DiffOp::TimelineUpdated {
            composition_id,
            old_timeline,
            new_timeline,
        } => {
            let timeline = find_timeline_mut(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TimelineUpdated: timed composition not found",
                }
            })?;
            if timeline != old_timeline {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TimelineUpdated: current timeline diverged",
                });
            }
            *timeline = new_timeline.clone();
            Ok(())
        }
        DiffOp::AudioTrackAdded {
            composition_id,
            index,
            track,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackAdded: timed composition not found",
                }
            })?;
            validate_audio_track_dynamic(project, track, duration)?;
            if composition_has_track_id(project, composition_id, &track.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackAdded: track id already exists",
                });
            }
            for clip in &track.clips {
                if composition_has_clip_id(project, composition_id, &clip.id) {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay AudioTrackAdded: clip id already exists",
                    });
                }
            }
            let existing_len = project.audio_tracks(composition_id).len();
            if *index > existing_len {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackAdded: insertion index out of bounds",
                });
            }
            project
                .audio_tracks
                .entry(composition_id.clone())
                .or_default()
                .insert(*index, track.clone());
            Ok(())
        }
        DiffOp::AudioTrackUpdated {
            composition_id,
            track_id,
            old_track,
            new_track,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackUpdated: timed composition not found",
                }
            })?;
            validate_audio_track_dynamic(project, new_track, duration)?;
            let tracks = project.audio_tracks.get_mut(composition_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackUpdated: audio tracks not found",
                },
            )?;
            let track = tracks
                .iter_mut()
                .find(|track| track.id == *track_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackUpdated: track not found",
                })?;
            if track != old_track {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioTrackUpdated: current track state diverged",
                });
            }
            *track = new_track.clone();
            Ok(())
        }
        DiffOp::AudioTrackRemoved {
            composition_id,
            index,
            track,
        } => {
            let became_empty = {
                let tracks = project.audio_tracks.get_mut(composition_id).ok_or(
                    EngineError::CorruptHistory {
                        reason: "cannot replay AudioTrackRemoved: audio tracks not found",
                    },
                )?;
                let Some(existing) = tracks.get(*index) else {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay AudioTrackRemoved: index out of bounds",
                    });
                };
                if existing != track {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay AudioTrackRemoved: track at index diverged",
                    });
                }
                let _ = tracks.remove(*index);
                tracks.is_empty()
            };
            if became_empty {
                let _ = project.audio_tracks.remove(composition_id);
            }
            Ok(())
        }
        DiffOp::AudioClipAdded {
            composition_id,
            track_id,
            index,
            clip,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipAdded: timed composition not found",
                }
            })?;
            if composition_has_clip_id(project, composition_id, &clip.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipAdded: clip id already exists",
                });
            }
            validate_audio_clip_dynamic(project, clip, duration)?;
            let track_index =
                find_audio_track_index(project, composition_id, track_id).map_err(|_| {
                    EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipAdded: audio track not found",
                    }
                })?;
            let clip_range = clip.timeline_range()?;
            {
                let track = project
                    .audio_tracks(composition_id)
                    .get(track_index)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipAdded: audio track not found",
                    })?;
                if *index > track.clips.len() {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipAdded: insertion index out of bounds",
                    });
                }
                for existing in &track.clips {
                    let existing_range = existing.timeline_range()?;
                    if existing_range.intersects(clip_range) {
                        return Err(EngineError::CorruptHistory {
                            reason: "cannot replay AudioClipAdded: clip overlaps existing clip",
                        });
                    }
                }
            }
            let track = project
                .audio_tracks
                .get_mut(composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipAdded: audio track not found",
                })?;
            track.clips.insert(*index, clip.clone());
            Ok(())
        }
        DiffOp::AudioClipUpdated {
            composition_id,
            track_id,
            clip_id,
            old_clip,
            new_clip,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipUpdated: timed composition not found",
                }
            })?;
            validate_audio_clip_dynamic(project, new_clip, duration)?;
            let track_index =
                find_audio_track_index(project, composition_id, track_id).map_err(|_| {
                    EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipUpdated: audio track not found",
                    }
                })?;
            let new_range = new_clip.timeline_range()?;
            {
                let track = project
                    .audio_tracks(composition_id)
                    .get(track_index)
                    .ok_or(EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipUpdated: audio track not found",
                    })?;
                for existing in &track.clips {
                    if existing.id == *clip_id {
                        continue;
                    }
                    let existing_range = existing.timeline_range()?;
                    if existing_range.intersects(new_range) {
                        return Err(EngineError::CorruptHistory {
                            reason: "cannot replay AudioClipUpdated: clip overlaps existing clip",
                        });
                    }
                }
            }
            let track = project
                .audio_tracks
                .get_mut(composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipUpdated: audio track not found",
                })?;
            let clip = track
                .clips
                .iter_mut()
                .find(|clip| clip.id == *clip_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipUpdated: clip not found",
                })?;
            if clip != old_clip {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipUpdated: current clip state diverged",
                });
            }
            *clip = new_clip.clone();
            Ok(())
        }
        DiffOp::AudioClipRemoved {
            composition_id,
            track_id,
            index,
            clip,
        } => {
            let track_index =
                find_audio_track_index(project, composition_id, track_id).map_err(|_| {
                    EngineError::CorruptHistory {
                        reason: "cannot replay AudioClipRemoved: audio track not found",
                    }
                })?;
            let track = project
                .audio_tracks
                .get_mut(composition_id)
                .and_then(|tracks| tracks.get_mut(track_index))
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipRemoved: audio track not found",
                })?;
            let Some(existing) = track.clips.get(*index) else {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipRemoved: index out of bounds",
                });
            };
            if existing != clip {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay AudioClipRemoved: clip at index diverged",
                });
            }
            let _ = track.clips.remove(*index);
            Ok(())
        }
        DiffOp::ProjectTitleUpdated {
            old_title,
            new_title,
        } => {
            if project.title != *old_title {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay ProjectTitleUpdated: title diverged",
                });
            }
            project.title = new_title.clone();
            Ok(())
        }
        DiffOp::DeliverableUpdated {
            deliverable_id,
            old_deliverable,
            new_deliverable,
        } => {
            new_deliverable.validate(&project.compositions)?;
            let deliverable = project.deliverables.get_mut(deliverable_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay DeliverableUpdated: deliverable not found",
                },
            )?;
            if deliverable != old_deliverable {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay DeliverableUpdated: current deliverable state diverged",
                });
            }
            *deliverable = new_deliverable.clone();
            Ok(())
        }
        DiffOp::TimedShapeAdded {
            composition_id,
            index,
            shape_layer,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeAdded: timed composition not found",
                }
            })?;
            let _ = shape_layer.validate(duration, &project.variables)?;
            let existing = project.timed_shapes(composition_id);
            if existing.len() >= MAX_TIMED_SHAPES_PER_COMPOSITION {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeAdded: exceeds maximum timed shapes",
                });
            }
            if existing.iter().any(|s| s.id == shape_layer.id) {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeAdded: shape id already exists",
                });
            }
            if *index > existing.len() {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeAdded: insertion index out of bounds",
                });
            }
            project
                .timed_shapes
                .entry(composition_id.clone())
                .or_default()
                .insert(*index, shape_layer.clone());
            Ok(())
        }
        DiffOp::TimedShapeUpdated {
            composition_id,
            shape_id,
            old_shape,
            new_shape,
        } => {
            let duration = timeline_duration(project, composition_id).map_err(|_| {
                EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeUpdated: timed composition not found",
                }
            })?;
            let _ = new_shape.validate(duration, &project.variables)?;
            let shapes = project.timed_shapes.get_mut(composition_id).ok_or(
                EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeUpdated: timed shapes not found",
                },
            )?;
            let target = shapes
                .iter_mut()
                .find(|s| s.id == *shape_id)
                .ok_or(EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeUpdated: timed shape not found",
                })?;
            if target != old_shape {
                return Err(EngineError::CorruptHistory {
                    reason: "cannot replay TimedShapeUpdated: current shape state diverged",
                });
            }
            *target = new_shape.clone();
            Ok(())
        }
        DiffOp::TimedShapeRemoved {
            composition_id,
            index,
            shape_layer,
        } => {
            let became_empty = {
                let shapes = project.timed_shapes.get_mut(composition_id).ok_or(
                    EngineError::CorruptHistory {
                        reason: "cannot replay TimedShapeRemoved: timed shapes not found",
                    },
                )?;
                let Some(existing) = shapes.get(*index) else {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay TimedShapeRemoved: index out of bounds",
                    });
                };
                if existing != shape_layer {
                    return Err(EngineError::CorruptHistory {
                        reason: "cannot replay TimedShapeRemoved: shape at index diverged",
                    });
                }
                let _ = shapes.remove(*index);
                shapes.is_empty()
            };
            if became_empty {
                let _ = project.timed_shapes.remove(composition_id);
            }
            Ok(())
        }
    }
}

fn projects_match_ignoring_updated_at(a: &Project, b: &Project) -> bool {
    let Project {
        schema_version: a_schema_version,
        title: a_title,
        created_at: a_created_at,
        updated_at: _,
        media: a_media,
        transcripts: a_transcripts,
        variables: a_variables,
        variable_bindings: a_variable_bindings,
        compositions: a_compositions,
        audio_tracks: a_audio_tracks,
        timed_shapes: a_timed_shapes,
        deliverables: a_deliverables,
        ext: a_ext,
    } = a;
    let Project {
        schema_version: b_schema_version,
        title: b_title,
        created_at: b_created_at,
        updated_at: _,
        media: b_media,
        transcripts: b_transcripts,
        variables: b_variables,
        variable_bindings: b_variable_bindings,
        compositions: b_compositions,
        audio_tracks: b_audio_tracks,
        timed_shapes: b_timed_shapes,
        deliverables: b_deliverables,
        ext: b_ext,
    } = b;

    a_schema_version == b_schema_version
        && a_title == b_title
        && a_created_at == b_created_at
        && a_media == b_media
        && a_transcripts == b_transcripts
        && a_variables == b_variables
        && a_variable_bindings == b_variable_bindings
        && a_compositions == b_compositions
        && a_audio_tracks == b_audio_tracks
        && a_timed_shapes == b_timed_shapes
        && a_deliverables == b_deliverables
        && a_ext == b_ext
}

pub(crate) fn validate_copy_docs_consistency(
    project: &Project,
    copy_docs: &BTreeMap<String, String>,
) -> Result<(), EngineError> {
    if copy_docs.len() > MAX_COPY_DOCS_PER_PROJECT {
        return Err(EngineError::Doc(DocError::InvalidField {
            field: "copy_docs",
            reason: "project exceeds maximum allowed Copy Docs (256)",
        }));
    }
    for (path, content) in copy_docs {
        let normalized = validate_copy_doc_path(path)?;
        if normalized != *path {
            return Err(EngineError::Doc(DocError::InvalidField {
                field: "copy_docs",
                reason: "Copy Doc path must be normalized POSIX `docs/.../*.md`",
            }));
        }
        validate_copy_doc_content(content)?;
    }

    for deliverable in project.deliverables.values() {
        for doc in &deliverable.copy_docs {
            if !copy_docs.contains_key(doc.path.as_str()) {
                return Err(EngineError::CorruptHistory {
                    reason: "copy_docs state is missing an attached CopyDoc path from project",
                });
            }
        }
    }

    Ok(())
}

pub(crate) fn validate_transcript_docs_consistency(
    project: &Project,
    transcript_docs: &BTreeMap<String, TranscriptDocument>,
) -> Result<(), EngineError> {
    for (id, doc) in transcript_docs {
        doc.validate()?;
        if doc.id != *id {
            return Err(EngineError::CorruptHistory {
                reason: "loaded transcript document key does not match TranscriptDocument.id",
            });
        }
        if let Some(asset) = project.transcripts.get(id)
            && (doc.language != asset.language
                || doc.words.len() != asset.word_count as usize
                || doc.duration() != asset.duration)
        {
            return Err(EngineError::CorruptHistory {
                reason: "loaded transcript document diverged from registered TranscriptAsset",
            });
        }
    }
    Ok(())
}

/// Drops any loaded in-memory transcript document whose content identity no longer matches
/// `project.transcripts` after a `RestoreDocument` / `DocumentReplaced` replacement, returning
/// the dropped documents so the commit can record an invertible `TranscriptDocsUpdated` op.
fn reconcile_transcript_docs_after_replace(
    project: &Project,
    transcript_docs: &mut BTreeMap<String, TranscriptDocument>,
) -> BTreeMap<String, TranscriptDocument> {
    let mut dropped = BTreeMap::new();
    let mismatch_ids: Vec<String> = transcript_docs
        .iter()
        .filter_map(|(id, doc)| {
            let matches = project.transcripts.get(id).is_some_and(|asset| {
                doc.id == *id
                    && doc.language == asset.language
                    && doc.words.len() == asset.word_count as usize
                    && doc.duration() == asset.duration
                    && doc
                        .to_json_pretty()
                        .is_ok_and(|rendered| sha256_bytes(rendered.as_bytes()) == asset.sha256)
            });
            if matches { None } else { Some(id.clone()) }
        })
        .collect();
    for id in mismatch_ids {
        if let Some(doc) = transcript_docs.remove(&id) {
            dropped.insert(id, doc);
        }
    }
    dropped
}

#[cfg(test)]
mod shape_review_tests {
    use super::*;
    use zonda_doc::{
        Clip, ColorRgba, MediaKind, MediaStorage, ShapeFill, ShapeLayer, SmartMedia,
        TRANSCRIPT_SCHEMA_VERSION, TimedShapeLayer, Track, TrackKind, TranscriptAsset,
        TranscriptWord, Transform2D, sha256_bytes,
    };
    use zonda_proto::{RippleDeleteTarget, TranscriptCutMode, TranscriptCutSpan};
    use zonda_time::{FrameRate, Rational, TICKS_PER_SECOND, TimeRange};

    fn make_timed_project_with_shapes() -> (Project, TranscriptDocument) {
        let mut project = Project::new("Shape Sync", "2026-12-20T18:00:00Z").expect("project");
        let clip_dur = Ticks::new(4 * TICKS_PER_SECOND);
        let words = vec![
            TranscriptWord {
                index: 0,
                text: "one".to_string(),
                start: Ticks::new(0),
                end: Ticks::new(TICKS_PER_SECOND),
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 1,
                text: "two".to_string(),
                start: Ticks::new(TICKS_PER_SECOND),
                end: Ticks::new(2 * TICKS_PER_SECOND),
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 2,
                text: "three".to_string(),
                start: Ticks::new(2 * TICKS_PER_SECOND),
                end: Ticks::new(3 * TICKS_PER_SECOND),
                confidence_bps: Some(9900),
            },
            TranscriptWord {
                index: 3,
                text: "four".to_string(),
                start: Ticks::new(3 * TICKS_PER_SECOND),
                end: Ticks::new(4 * TICKS_PER_SECOND),
                confidence_bps: Some(9900),
            },
        ];
        let transcript_doc = TranscriptDocument {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            id: "tr-1".to_string(),
            source_media_id: Some("vid-1".to_string()),
            language: "en".to_string(),
            words,
        };
        let transcript_json = transcript_doc.to_json_pretty().expect("serialize tr");
        project.transcripts.insert(
            "tr-1".to_string(),
            TranscriptAsset {
                id: "tr-1".to_string(),
                source_media_id: Some("vid-1".to_string()),
                language: "en".to_string(),
                asset_path: "assets/transcripts/tr-1.json".to_string(),
                sha256: sha256_bytes(transcript_json.as_bytes()),
                size_bytes: transcript_json.len() as u64,
                word_count: 4,
                duration: clip_dur,
            },
        );
        project.media.insert(
            "vid-1".to_string(),
            SmartMedia {
                id: "vid-1".to_string(),
                kind: MediaKind::Video,
                storage: MediaStorage::CopiedAsset,
                asset_path: "assets/vid.mp4".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                width: 640,
                height: 360,
                duration: Some(clip_dur),
            },
        );
        project.compositions.insert(
            "comp-t".to_string(),
            Composition {
                id: "comp-t".to_string(),
                name: "Timed".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 640,
                        height: 360,
                        frame_rate: FrameRate::new(30, 1).expect("fps"),
                        duration: clip_dur,
                        background: ColorRgba::from_u8(16, 16, 20, 255),
                        tracks: vec![Track {
                            id: "track-v1".to_string(),
                            name: "Main Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "vid-1".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: clip_dur,
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        }],
                    },
                },
            },
        );

        let sample_shape = ShapeLayer {
            geometry: ShapeGeometry::Rect {
                width: 120.0,
                height: 60.0,
                corner_radius: 8.0,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(230, 160, 60, 255)),
            stroke: None,
        };
        // Shape 0: consumed by [1s, 2s)
        project
            .add_timed_shape(
                "comp-t",
                TimedShapeLayer {
                    id: "ts-consumed".to_string(),
                    name: "Consumed".to_string(),
                    timeline_in: Ticks::new(TICKS_PER_SECOND),
                    duration: Ticks::new(TICKS_PER_SECOND),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D::identity(),
                    shape: sample_shape.clone(),
                    fill_variable: None,
                    stroke_variable: None,
                },
            )
            .expect("add consumed");
        // Shape 1: overlaps [1s, 2s) spanning [0.5s, 2.5s) -> trims to [0.5s, 1.5s) (duration 1s)
        project
            .add_timed_shape(
                "comp-t",
                TimedShapeLayer {
                    id: "ts-overlap".to_string(),
                    name: "Overlap".to_string(),
                    timeline_in: Ticks::new(TICKS_PER_SECOND / 2),
                    duration: Ticks::new(2 * TICKS_PER_SECOND),
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D::identity(),
                    shape: sample_shape.clone(),
                    fill_variable: None,
                    stroke_variable: None,
                },
            )
            .expect("add overlap");
        // Shape 2: after [1s, 2s) spanning [3s, 4s) -> shifts to [2s, 3s)
        project
            .add_timed_shape(
                "comp-t",
                TimedShapeLayer {
                    id: "ts-after".to_string(),
                    name: "After".to_string(),
                    timeline_in: Ticks::new(3 * TICKS_PER_SECOND),
                    duration: Ticks::new(TICKS_PER_SECOND),
                    visible: true,
                    locked: true,
                    opacity: 1.0,
                    transform: Transform2D::identity(),
                    shape: sample_shape,
                    fill_variable: None,
                    stroke_variable: None,
                },
            )
            .expect("add after");
        (project, transcript_doc)
    }

    #[test]
    fn set_timed_shape_lock_unlocks_and_undoes_cleanly() {
        let (project, _) = make_timed_project_with_shapes();
        let mut bus = CommandBus::new(project).expect("bus");

        let fail_tx = Transaction::single(
            "Remove locked",
            Command::RemoveTimedShape {
                composition_id: "comp-t".to_string(),
                shape_id: "ts-after".to_string(),
            },
        )
        .expect("tx");
        assert!(bus.commit(fail_tx, "2026-12-20T18:01:00Z").is_err());

        let unlock_tx = Transaction::single(
            "Unlock timed shape",
            Command::SetTimedShapeLock {
                composition_id: "comp-t".to_string(),
                shape_id: "ts-after".to_string(),
                locked: false,
            },
        )
        .expect("unlock tx");
        bus.commit(unlock_tx, "2026-12-20T18:02:00Z")
            .expect("commit unlock");
        assert!(
            !bus.project()
                .timed_shapes("comp-t")
                .iter()
                .find(|s| s.id == "ts-after")
                .expect("ts-after")
                .locked
        );

        let remove_tx = Transaction::single(
            "Remove unlocked",
            Command::RemoveTimedShape {
                composition_id: "comp-t".to_string(),
                shape_id: "ts-after".to_string(),
            },
        )
        .expect("remove tx");
        bus.commit(remove_tx, "2026-12-20T18:03:00Z")
            .expect("commit remove");
        assert_eq!(bus.project().timed_shapes("comp-t").len(), 2);

        bus.undo().expect("undo remove");
        bus.undo().expect("undo unlock");
        assert!(
            bus.project()
                .timed_shapes("comp-t")
                .iter()
                .find(|s| s.id == "ts-after")
                .expect("ts-after")
                .locked
        );
    }

    #[test]
    fn transcript_cut_and_whole_timeline_ripple_delete_sync_timed_shapes_and_undo() {
        let (mut project, tr_doc) = make_timed_project_with_shapes();
        // Unlock `ts-after` so all three shapes participate in ripple/cut synchronization.
        for s in project
            .timed_shapes
            .get_mut("comp-t")
            .expect("timed shapes")
        {
            s.locked = false;
        }
        let initial_shapes = project.timed_shapes("comp-t").to_vec();
        let mut tr_map = BTreeMap::new();
        tr_map.insert(tr_doc.id.clone(), tr_doc);
        let mut bus =
            CommandBus::new_with_assets(project.clone(), BTreeMap::new(), tr_map).expect("bus");

        let cut_tx = Transaction::single(
            "Cut word 1",
            Command::TranscriptCut {
                composition_id: "comp-t".to_string(),
                transcript_id: "tr-1".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 1,
                }],
                timeline_offset: Some(Ticks::ZERO),
            },
        )
        .expect("cut tx");
        let cut_diff = bus
            .commit(cut_tx, "2026-12-20T18:01:00Z")
            .expect("commit transcript cut");
        assert_eq!(cut_diff.ops.len(), 1);
        cut_diff.validate().expect("diff validates");

        let shapes_after = bus.project().timed_shapes("comp-t");
        assert_eq!(shapes_after.len(), 2);
        assert_eq!(shapes_after[0].id, "ts-overlap");
        assert_eq!(shapes_after[0].timeline_in, Ticks::new(TICKS_PER_SECOND / 2));
        assert_eq!(shapes_after[0].duration, Ticks::new(TICKS_PER_SECOND));
        assert_eq!(shapes_after[1].id, "ts-after");
        assert_eq!(shapes_after[1].timeline_in, Ticks::new(2 * TICKS_PER_SECOND));
        assert_eq!(shapes_after[1].duration, Ticks::new(TICKS_PER_SECOND));

        bus.undo().expect("undo transcript cut");
        assert_eq!(
            bus.project().timed_shapes("comp-t"),
            initial_shapes.as_slice()
        );

        bus.redo().expect("redo transcript cut");
        assert_eq!(bus.project().timed_shapes("comp-t").len(), 2);

        let mut bus2 = CommandBus::new(project).expect("bus2");
        let ripple_tx = Transaction::single(
            "Ripple delete [1s, 2s)",
            Command::RippleDelete {
                composition_id: "comp-t".to_string(),
                target: RippleDeleteTarget::Range {
                    track_id: None,
                    range: TimeRange::new(
                        Ticks::new(TICKS_PER_SECOND),
                        Ticks::new(2 * TICKS_PER_SECOND),
                    )
                    .expect("range"),
                },
            },
        )
        .expect("ripple tx");
        let ripple_diff = bus2
            .commit(ripple_tx, "2026-12-20T18:04:00Z")
            .expect("commit ripple");
        assert_eq!(ripple_diff.ops.len(), 1);
        ripple_diff.validate().expect("ripple diff validates");
        let after_ripple = bus2.project().timed_shapes("comp-t");
        assert_eq!(after_ripple.len(), 2);
        assert_eq!(after_ripple[0].id, "ts-overlap");
        assert_eq!(after_ripple[0].duration, Ticks::new(TICKS_PER_SECOND));
        assert_eq!(after_ripple[1].id, "ts-after");
        assert_eq!(
            after_ripple[1].timeline_in,
            Ticks::new(2 * TICKS_PER_SECOND)
        );

        bus2.undo().expect("undo ripple");
        assert_eq!(
            bus2.project().timed_shapes("comp-t"),
            initial_shapes.as_slice()
        );
        bus2.redo().expect("redo ripple");
        assert_eq!(bus2.project().timed_shapes("comp-t").len(), 2);
    }

    #[test]
    fn max_256_timed_shapes_transcript_cut_and_ripple_delete_validate_and_undo_redo() {
        let (mut project, tr_doc) = make_timed_project_with_shapes();
        project.timed_shapes.clear();

        let sample_shape = ShapeLayer {
            geometry: ShapeGeometry::Rect {
                width: 40.0,
                height: 20.0,
                corner_radius: 4.0,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(200, 120, 40, 255)),
            stroke: None,
        };
        for idx in 0..MAX_TIMED_SHAPES_PER_COMPOSITION {
            let (timeline_in, duration) = match idx % 3 {
                // Consumed by [1s, 2s)
                0 => (Ticks::new(TICKS_PER_SECOND), Ticks::new(TICKS_PER_SECOND)),
                // Overlaps [1s, 2s): [0.5s, 2.5s) -> [0.5s, 1.5s)
                1 => (
                    Ticks::new(TICKS_PER_SECOND / 2),
                    Ticks::new(2 * TICKS_PER_SECOND),
                ),
                // Strictly after [1s, 2s): [3s, 4s) -> [2s, 3s)
                _ => (
                    Ticks::new(3 * TICKS_PER_SECOND),
                    Ticks::new(TICKS_PER_SECOND),
                ),
            };
            project
                .add_timed_shape(
                    "comp-t",
                    TimedShapeLayer {
                        id: format!("ts-{idx:03}"),
                        name: format!("Shape {idx}"),
                        timeline_in,
                        duration,
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D::identity(),
                        shape: sample_shape.clone(),
                        fill_variable: None,
                        stroke_variable: None,
                    },
                )
                .expect("add timed shape");
        }
        assert_eq!(
            project.timed_shapes("comp-t").len(),
            MAX_TIMED_SHAPES_PER_COMPOSITION
        );
        let initial_shapes = project.timed_shapes("comp-t").to_vec();

        // 1. TranscriptCut with 256 timed shapes produces 1 DiffOp, validates, undoes, redoes.
        let mut tr_map = BTreeMap::new();
        tr_map.insert(tr_doc.id.clone(), tr_doc);
        let mut bus =
            CommandBus::new_with_assets(project.clone(), BTreeMap::new(), tr_map).expect("bus");
        let cut_tx = Transaction::single(
            "Cut word 1 with 256 shapes",
            Command::TranscriptCut {
                composition_id: "comp-t".to_string(),
                transcript_id: "tr-1".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 1,
                }],
                timeline_offset: Some(Ticks::ZERO),
            },
        )
        .expect("cut tx");
        let cut_diff = bus
            .commit(cut_tx, "2026-12-20T18:10:00Z")
            .expect("commit 256-shape transcript cut");
        assert_eq!(cut_diff.ops.len(), 1);
        cut_diff.validate().expect("diff validates");
        for entry in bus.undo_stack() {
            entry.validate().expect("history entry validates");
        }
        let expected_remaining = MAX_TIMED_SHAPES_PER_COMPOSITION
            - (0..MAX_TIMED_SHAPES_PER_COMPOSITION)
                .filter(|i| i % 3 == 0)
                .count();
        assert_eq!(bus.project().timed_shapes("comp-t").len(), expected_remaining);
        let undo_diff = bus.undo().expect("undo 256-shape transcript cut");
        undo_diff.validate().expect("undo diff validates");
        assert_eq!(
            bus.project().timed_shapes("comp-t"),
            initial_shapes.as_slice()
        );
        let redo_diff = bus.redo().expect("redo 256-shape transcript cut");
        redo_diff.validate().expect("redo diff validates");
        assert_eq!(bus.project().timed_shapes("comp-t").len(), expected_remaining);

        // 2. Whole-timeline RippleDelete with 256 timed shapes produces 1 DiffOp, validates, undoes, redoes.
        let mut bus2 = CommandBus::new(project).expect("bus2");
        let ripple_tx = Transaction::single(
            "Ripple delete [1s, 2s) with 256 shapes",
            Command::RippleDelete {
                composition_id: "comp-t".to_string(),
                target: RippleDeleteTarget::Range {
                    track_id: None,
                    range: TimeRange::new(
                        Ticks::new(TICKS_PER_SECOND),
                        Ticks::new(2 * TICKS_PER_SECOND),
                    )
                    .expect("range"),
                },
            },
        )
        .expect("ripple tx");
        let ripple_diff = bus2
            .commit(ripple_tx, "2026-12-20T18:11:00Z")
            .expect("commit 256-shape ripple delete");
        assert_eq!(ripple_diff.ops.len(), 1);
        ripple_diff.validate().expect("ripple diff validates");
        for entry in bus2.undo_stack() {
            entry.validate().expect("ripple history entry validates");
        }
        assert_eq!(
            bus2.project().timed_shapes("comp-t").len(),
            expected_remaining
        );
        bus2.undo().expect("undo 256-shape ripple delete");
        assert_eq!(
            bus2.project().timed_shapes("comp-t"),
            initial_shapes.as_slice()
        );
        bus2.redo().expect("redo 256-shape ripple delete");
        assert_eq!(
            bus2.project().timed_shapes("comp-t").len(),
            expected_remaining
        );
    }

    #[test]
    fn update_timeline_validates_timed_shapes_and_preserves_undo() {
        let (mut project, _) = make_timed_project_with_shapes();
        // Keep only one unlocked shape at [3s, 4s) and trim the video clip to [0s, 2s) so shortening
        // timeline duration to 2s violates ONLY the timed shape bound.
        let CompositionKind::Timed { timeline } = &mut project
            .compositions
            .get_mut("comp-t")
            .expect("comp-t")
            .body
        else {
            panic!("expected timed composition");
        };
        timeline.tracks[0].clips[0].duration = Ticks::new(2 * TICKS_PER_SECOND);
        project.timed_shapes.get_mut("comp-t").expect("shapes").retain(|s| s.id == "ts-after");
        project.timed_shapes.get_mut("comp-t").expect("shapes")[0].locked = false;

        let mut bus = CommandBus::new(project.clone()).expect("bus");
        let before_json = bus.project().to_json_pretty().expect("before");

        // Invalid order 1: UpdateTimeline(4s -> 2s) BEFORE RemoveTimedShape([3s, 4s)) must reject.
        let bad_remove_tx = Transaction::new(
            "Shorten then remove shape",
            vec![
                Command::UpdateTimeline {
                    composition_id: "comp-t".to_string(),
                    duration: Some(Ticks::new(2 * TICKS_PER_SECOND)),
                    frame_rate: None,
                    background: None,
                },
                Command::RemoveTimedShape {
                    composition_id: "comp-t".to_string(),
                    shape_id: "ts-after".to_string(),
                },
            ],
        )
        .expect("tx");
        assert!(
            bus.commit(bad_remove_tx, "2026-12-20T18:20:00Z").is_err(),
            "UpdateTimeline shortening past an active timed shape must fail before RemoveTimedShape"
        );
        assert_eq!(bus.project().to_json_pretty().expect("unchanged"), before_json);

        // Invalid order 2: UpdateTimeline(4s -> 2s) BEFORE UpdateTimedShape moving it inside [0, 2s) must reject.
        let bad_update_tx = Transaction::new(
            "Shorten then move shape",
            vec![
                Command::UpdateTimeline {
                    composition_id: "comp-t".to_string(),
                    duration: Some(Ticks::new(2 * TICKS_PER_SECOND)),
                    frame_rate: None,
                    background: None,
                },
                Command::UpdateTimedShape {
                    composition_id: "comp-t".to_string(),
                    shape_id: "ts-after".to_string(),
                    name: None,
                    timeline_in: Some(Ticks::ZERO),
                    duration: Some(Ticks::new(TICKS_PER_SECOND)),
                    visible: None,
                    opacity: None,
                    transform: None,
                    geometry: None,
                    fill: None,
                    stroke: None,
                    corner_radius: None,
                    fill_variable: None,
                    stroke_variable: None,
                },
            ],
        )
        .expect("tx");
        assert!(
            bus.commit(bad_update_tx, "2026-12-20T18:21:00Z").is_err(),
            "UpdateTimeline shortening past an active timed shape must fail before UpdateTimedShape"
        );
        assert_eq!(bus.project().to_json_pretty().expect("unchanged"), before_json);

        // Valid order 1: UpdateTimedShape BEFORE UpdateTimeline commits, undoes, and redoes cleanly.
        let good_update_tx = Transaction::new(
            "Move shape then shorten",
            vec![
                Command::UpdateTimedShape {
                    composition_id: "comp-t".to_string(),
                    shape_id: "ts-after".to_string(),
                    name: None,
                    timeline_in: Some(Ticks::ZERO),
                    duration: Some(Ticks::new(TICKS_PER_SECOND)),
                    visible: None,
                    opacity: None,
                    transform: None,
                    geometry: None,
                    fill: None,
                    stroke: None,
                    corner_radius: None,
                    fill_variable: None,
                    stroke_variable: None,
                },
                Command::UpdateTimeline {
                    composition_id: "comp-t".to_string(),
                    duration: Some(Ticks::new(2 * TICKS_PER_SECOND)),
                    frame_rate: None,
                    background: None,
                },
            ],
        )
        .expect("tx");
        bus.commit(good_update_tx, "2026-12-20T18:22:00Z")
            .expect("commit valid move+shorten");
        bus.undo().expect("undo move+shorten");
        assert_eq!(
            bus.project().timed_shapes("comp-t")[0].timeline_in,
            Ticks::new(3 * TICKS_PER_SECOND)
        );
        bus.redo().expect("redo move+shorten");
        assert_eq!(
            bus.project().timed_shapes("comp-t")[0].timeline_in,
            Ticks::ZERO
        );

        // Valid order 2: RemoveTimedShape BEFORE UpdateTimeline commits, undoes, and redoes cleanly.
        let mut bus2 = CommandBus::new(project).expect("bus2");
        let good_remove_tx = Transaction::new(
            "Remove shape then shorten",
            vec![
                Command::RemoveTimedShape {
                    composition_id: "comp-t".to_string(),
                    shape_id: "ts-after".to_string(),
                },
                Command::UpdateTimeline {
                    composition_id: "comp-t".to_string(),
                    duration: Some(Ticks::new(2 * TICKS_PER_SECOND)),
                    frame_rate: None,
                    background: None,
                },
            ],
        )
        .expect("tx");
        bus2.commit(good_remove_tx, "2026-12-20T18:23:00Z")
            .expect("commit valid remove+shorten");
        assert!(bus2.project().timed_shapes("comp-t").is_empty());
        bus2.undo().expect("undo remove+shorten");
        assert_eq!(bus2.project().timed_shapes("comp-t").len(), 1);
        assert_eq!(
            bus2.project().timed_shapes("comp-t")[0].timeline_in,
            Ticks::new(3 * TICKS_PER_SECOND)
        );
        bus2.redo().expect("redo remove+shorten");
        assert!(bus2.project().timed_shapes("comp-t").is_empty());
    }

    #[test]
    fn locked_timed_shape_rejects_affected_ripple_and_transcript_cut_but_allows_untouched() {
        let (project, tr_doc) = make_timed_project_with_shapes();
        // `ts-after` is locked at [3s, 4s), so cutting/rippling [1s, 2s) would shift it and must fail.
        let before_json = project.to_json_pretty().expect("before");
        let mut tr_map = BTreeMap::new();
        tr_map.insert(tr_doc.id.clone(), tr_doc.clone());
        let mut bus =
            CommandBus::new_with_assets(project.clone(), BTreeMap::new(), tr_map).expect("bus");

        let cut_tx = Transaction::single(
            "Cut word 1 while locked shape follows",
            Command::TranscriptCut {
                composition_id: "comp-t".to_string(),
                transcript_id: "tr-1".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 1,
                }],
                timeline_offset: Some(Ticks::ZERO),
            },
        )
        .expect("cut tx");
        let err = bus
            .commit(cut_tx, "2026-12-20T18:30:00Z")
            .expect_err("locked timed shape must reject TranscriptCut");
        assert!(matches!(err, EngineError::LayerLocked { ref layer_id } if layer_id == "ts-after"));
        assert_eq!(bus.project().to_json_pretty().expect("unchanged"), before_json);

        let ripple_tx = Transaction::single(
            "Ripple delete [1s, 2s) while locked shape follows",
            Command::RippleDelete {
                composition_id: "comp-t".to_string(),
                target: RippleDeleteTarget::Range {
                    track_id: None,
                    range: TimeRange::new(
                        Ticks::new(TICKS_PER_SECOND),
                        Ticks::new(2 * TICKS_PER_SECOND),
                    )
                    .expect("range"),
                },
            },
        )
        .expect("ripple tx");
        let err = bus
            .commit(ripple_tx, "2026-12-20T18:31:00Z")
            .expect_err("locked timed shape must reject whole-timeline RippleDelete");
        assert!(matches!(err, EngineError::LayerLocked { ref layer_id } if layer_id == "ts-after"));
        assert_eq!(bus.project().to_json_pretty().expect("unchanged"), before_json);

        // A locked shape strictly BEFORE the removed range ([0s, 0.5s)) is untouched and allowed.
        let mut untouched_project = project;
        let shapes = untouched_project
            .timed_shapes
            .get_mut("comp-t")
            .expect("shapes");
        shapes.retain(|s| s.id == "ts-after");
        shapes[0].timeline_in = Ticks::ZERO;
        shapes[0].duration = Ticks::new(TICKS_PER_SECOND / 2);
        shapes[0].locked = true;
        let locked_before = shapes[0].clone();

        let mut tr_map2 = BTreeMap::new();
        tr_map2.insert(tr_doc.id.clone(), tr_doc);
        let mut bus2 =
            CommandBus::new_with_assets(untouched_project, BTreeMap::new(), tr_map2).expect("bus2");
        let cut_tx2 = Transaction::single(
            "Cut word 1 with untouched locked shape before cut",
            Command::TranscriptCut {
                composition_id: "comp-t".to_string(),
                transcript_id: "tr-1".to_string(),
                mode: TranscriptCutMode::DeleteSpans,
                spans: vec![TranscriptCutSpan::Words {
                    start_index: 1,
                    end_index: 1,
                }],
                timeline_offset: Some(Ticks::ZERO),
            },
        )
        .expect("cut tx2");
        bus2.commit(cut_tx2, "2026-12-20T18:32:00Z")
            .expect("untouched locked shape must allow TranscriptCut");
        assert_eq!(bus2.project().timed_shapes("comp-t"), &[locked_before]);
        bus2.undo().expect("undo untouched cut");
    }
}
