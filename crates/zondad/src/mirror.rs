use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use zonda_doc::{
    AudioClip, Clip, CompositionKind, MAX_STATIC_PAGES, Page, Project, Timeline,
    TranscriptDocument, sha256_bytes,
};
use zonda_proto::{
    CompositionDimensions, DiffOp, DocumentDiff, apply_audio_track_clips_delta,
    apply_track_clips_delta, apply_transcript_words_delta,
};

use crate::client::DaemonClient;
use crate::error::DaemonError;
use crate::protocol::WsServerMessage;

/// Result of reconciling an incoming WebSocket diff against a local [`DocumentMirror`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorSyncOutcome {
    /// `base_revision == local_revision`: diff applied incrementally without an HTTP snapshot fetch.
    Applied { revision: u64 },
    /// Revision gap detected (`base_revision != local_revision`): re-baselined via HTTP snapshot fetch.
    Resynced {
        expected_base_revision: u64,
        observed_base_revision: u64,
        revision: u64,
    },
}

/// Client-side read-only `zonda-doc` mirror synchronized from `zondad` WebSocket diffs with
/// automatic HTTP full-state snapshot resync on any revision gap (ADR-0002).
#[derive(Debug, Clone)]
pub struct DocumentMirror {
    project_dir: PathBuf,
    revision: u64,
    project: Project,
    copy_docs: BTreeMap<String, String>,
    transcript_docs: BTreeMap<String, TranscriptDocument>,
}

impl DocumentMirror {
    /// Initializes a mirror by fetching an authenticated full-state snapshot over HTTP and
    /// fetching each registered transcript document in its own bounded response.
    pub async fn baseline(client: &DaemonClient, project_dir: &Path) -> Result<Self, DaemonError> {
        let snapshot = client.snapshot(project_dir).await?;
        let canonical_dir = PathBuf::from(&snapshot.project_dir);
        let transcript_docs =
            fetch_transcript_docs_bounded(client, &canonical_dir, &snapshot.project).await?;
        Ok(Self {
            project_dir: canonical_dir,
            revision: snapshot.revision,
            project: snapshot.project,
            copy_docs: snapshot.copy_docs,
            transcript_docs,
        })
    }

    /// Constructs a mirror from explicit state (for restoring cached snapshots or testing gaps).
    pub fn from_parts(project_dir: PathBuf, revision: u64, project: Project) -> Self {
        Self {
            project_dir,
            revision,
            project,
            copy_docs: BTreeMap::new(),
            transcript_docs: BTreeMap::new(),
        }
    }

    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    pub fn revision(&self) -> u64 {
        self.revision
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

    /// Reconciles an incoming `(base_revision, revision, diff)` event.
    ///
    /// If `base_revision != self.revision` (or incremental application fails), immediately re-baselines
    /// via an authenticated HTTP snapshot fetch from `client`.
    pub async fn apply_ws_diff(
        &mut self,
        client: &DaemonClient,
        base_revision: u64,
        revision: u64,
        diff: &DocumentDiff,
    ) -> Result<MirrorSyncOutcome, DaemonError> {
        let local_revision = self.revision;
        let contiguous = base_revision == local_revision
            && diff.base_revision == base_revision
            && diff.revision == revision
            && revision == base_revision.saturating_add(1)
            && diff.validate().is_ok();

        if contiguous {
            let mut staged = self.project.clone();
            let mut staged_copy_docs = self.copy_docs.clone();
            let mut staged_transcript_docs = self.transcript_docs.clone();
            if apply_diff_ops_with_assets(
                &mut staged,
                Some(&mut staged_copy_docs),
                Some(&mut staged_transcript_docs),
                &diff.ops,
            )
            .is_ok()
                && staged.validate().is_ok()
            {
                self.project = staged;
                self.copy_docs = staged_copy_docs;
                self.transcript_docs = staged_transcript_docs;
                self.revision = revision;
                return Ok(MirrorSyncOutcome::Applied { revision });
            }
        }

        let snapshot = client.snapshot(&self.project_dir).await?;
        let transcript_docs =
            fetch_transcript_docs_bounded(client, &self.project_dir, &snapshot.project).await?;
        self.project = snapshot.project;
        self.copy_docs = snapshot.copy_docs;
        self.transcript_docs = transcript_docs;
        self.revision = snapshot.revision;
        Ok(MirrorSyncOutcome::Resynced {
            expected_base_revision: local_revision,
            observed_base_revision: base_revision,
            revision: self.revision,
        })
    }

    /// Reconciles any incoming [`WsServerMessage`] (`Diff`, `ResyncRequired`, or `Hello`).
    ///
    /// Returns `Ok(None)` for `Hello` or messages targeting a different project than `self.project_dir`.
    /// A `ResyncRequired` with an empty `project_dir` (emitted on an unfiltered lagged WebSocket)
    /// always triggers a full-state snapshot resync.
    pub async fn apply_ws_message(
        &mut self,
        client: &DaemonClient,
        message: &WsServerMessage,
    ) -> Result<Option<MirrorSyncOutcome>, DaemonError> {
        match message {
            WsServerMessage::Hello { .. }
            | WsServerMessage::AgentEvent { .. }
            | WsServerMessage::PermissionRequest { .. }
            | WsServerMessage::ChatSessionConfigUpdated { .. }
            | WsServerMessage::ExportJobEvent { .. } => Ok(None),
            WsServerMessage::Diff {
                project_dir,
                base_revision,
                revision,
                diff,
            } => {
                if Path::new(project_dir) != self.project_dir.as_path() {
                    return Ok(None);
                }
                let outcome = self
                    .apply_ws_diff(client, *base_revision, *revision, diff)
                    .await?;
                Ok(Some(outcome))
            }
            WsServerMessage::ResyncRequired {
                project_dir,
                latest_revision,
            } => {
                if !project_dir.is_empty() && Path::new(project_dir) != self.project_dir.as_path() {
                    return Ok(None);
                }
                let local_revision = self.revision;
                let snapshot = client.snapshot(&self.project_dir).await?;
                let transcript_docs =
                    fetch_transcript_docs_bounded(client, &self.project_dir, &snapshot.project)
                        .await?;
                self.project = snapshot.project;
                self.copy_docs = snapshot.copy_docs;
                self.transcript_docs = transcript_docs;
                self.revision = snapshot.revision;
                Ok(Some(MirrorSyncOutcome::Resynced {
                    expected_base_revision: local_revision,
                    observed_base_revision: *latest_revision,
                    revision: self.revision,
                }))
            }
        }
    }
}

async fn fetch_transcript_docs_bounded(
    client: &DaemonClient,
    project_dir: &Path,
    project: &Project,
) -> Result<BTreeMap<String, TranscriptDocument>, DaemonError> {
    let mut docs = BTreeMap::new();
    for id in project.transcripts.keys() {
        let resp = client.transcript_doc(project_dir, id).await?;
        if let Some(doc) = resp.transcript {
            docs.insert(id.clone(), doc);
        }
    }
    Ok(docs)
}

/// Applies validated `DocumentDiff` operations directly onto a local `Project` mirror.
pub fn apply_diff_ops(project: &mut Project, ops: &[DiffOp]) -> Result<(), DaemonError> {
    apply_diff_ops_with_assets(project, None, None, ops)
}

fn apply_diff_ops_with_assets(
    project: &mut Project,
    mut copy_docs: Option<&mut BTreeMap<String, String>>,
    mut transcript_docs: Option<&mut BTreeMap<String, TranscriptDocument>>,
    ops: &[DiffOp],
) -> Result<(), DaemonError> {
    let mut saw_document_replaced = false;
    for op in ops {
        if matches!(op, DiffOp::DocumentReplaced { .. }) {
            saw_document_replaced = true;
        }
        apply_single_op(
            project,
            copy_docs.as_deref_mut(),
            transcript_docs.as_deref_mut(),
            op,
        )?;
    }
    if saw_document_replaced
        && let Some(docs) = transcript_docs
    {
        docs.retain(|id, doc| match project.transcripts.get(id) {
            Some(asset) => {
                doc.id == *id
                    && doc.language == asset.language
                    && doc.words.len() == asset.word_count as usize
                    && doc.duration() == asset.duration
                    && doc
                        .to_json_pretty()
                        .is_ok_and(|rendered| sha256_bytes(rendered.as_bytes()) == asset.sha256)
            }
            None => false,
        });
    }
    Ok(())
}

fn find_timeline_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Timeline, DaemonError> {
    let comp =
        project
            .compositions
            .get_mut(composition_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!("composition `{composition_id}` not found"),
            })?;
    match &mut comp.body {
        CompositionKind::Timed { timeline } => Ok(timeline),
        CompositionKind::Static { pages: _ } => Err(DaemonError::MirrorApply {
            reason: format!(
                "composition `{composition_id}` is static; track operations require a timed composition"
            ),
        }),
    }
}

fn find_static_pages_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
) -> Result<&'a mut Vec<Page>, DaemonError> {
    let comp =
        project
            .compositions
            .get_mut(composition_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!("composition `{composition_id}` not found"),
            })?;
    match &mut comp.body {
        CompositionKind::Static { pages } => Ok(pages),
        CompositionKind::Timed { timeline: _ } => Err(DaemonError::MirrorApply {
            reason: format!(
                "composition `{composition_id}` is timed; page operations require a static composition"
            ),
        }),
    }
}

fn find_page_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
    page_id: &str,
) -> Result<&'a mut Page, DaemonError> {
    let pages = find_static_pages_mut(project, composition_id)?;
    pages
        .iter_mut()
        .find(|p| p.id == page_id)
        .ok_or_else(|| DaemonError::MirrorApply {
            reason: format!("page `{page_id}` not found in composition `{composition_id}`"),
        })
}

fn apply_single_op(
    project: &mut Project,
    copy_docs: Option<&mut BTreeMap<String, String>>,
    transcript_docs: Option<&mut BTreeMap<String, TranscriptDocument>>,
    op: &DiffOp,
) -> Result<(), DaemonError> {
    match op {
        DiffOp::CompositionCreated { composition } => {
            if project.compositions.contains_key(&composition.id) {
                return Err(DaemonError::MirrorApply {
                    reason: format!("composition `{}` already exists in mirror", composition.id),
                });
            }
            project
                .compositions
                .insert(composition.id.clone(), composition.clone());
            Ok(())
        }
        DiffOp::CompositionRemoved { composition_id } => {
            if project.compositions.remove(composition_id).is_none() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("composition `{composition_id}` not found in mirror"),
                });
            }
            Ok(())
        }
        DiffOp::DeliverableCreated { deliverable } => {
            project
                .deliverables
                .insert(deliverable.id.clone(), deliverable.clone());
            Ok(())
        }
        DiffOp::DeliverableRemoved { deliverable_id } => {
            let _ = project.deliverables.remove(deliverable_id);
            Ok(())
        }
        DiffOp::DeliverableRenamed {
            deliverable_id,
            old_name: _,
            new_name,
        } => {
            let deliv = project.deliverables.get_mut(deliverable_id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("deliverable `{deliverable_id}` not found"),
                }
            })?;
            deliv.name = new_name.clone();
            Ok(())
        }
        DiffOp::PageRenamed {
            composition_id,
            page_id,
            old_name: _,
            new_name,
        } => {
            let page = find_page_mut(project, composition_id, page_id)?;
            page.name = new_name.clone();
            Ok(())
        }
        DiffOp::PageAdded {
            composition_id,
            index,
            page,
        } => {
            let pages = find_static_pages_mut(project, composition_id)?;
            if pages.len() >= MAX_STATIC_PAGES || *index > pages.len() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page insert index {index} out of bounds"),
                });
            }
            if pages.iter().any(|existing| existing.id == page.id) {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page `{}` already exists", page.id),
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
            let pages = find_static_pages_mut(project, composition_id)?;
            if pages.len() <= 1 {
                return Err(DaemonError::MirrorApply {
                    reason: "cannot remove final page from static composition".to_string(),
                });
            }
            let Some(existing) = pages.get(*index) else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page remove index {index} out of bounds"),
                });
            };
            if existing.id != *page_id {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page id mismatch at index {index}"),
                });
            }
            let _ = pages.remove(*index);
            Ok(())
        }
        DiffOp::PageReordered {
            composition_id,
            page_id,
            from_index,
            to_index,
        } => {
            let pages = find_static_pages_mut(project, composition_id)?;
            if *from_index >= pages.len() || *to_index >= pages.len() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page reorder {from_index} -> {to_index} out of bounds"),
                });
            }
            let Some(existing) = pages.get(*from_index) else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page reorder source {from_index} out of bounds"),
                });
            };
            if existing.id != *page_id {
                return Err(DaemonError::MirrorApply {
                    reason: format!("page id mismatch at reorder {from_index}"),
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
            let page = find_page_mut(project, composition_id, page_id)?;
            if *index > page.layers.len() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer insert index {index} out of bounds"),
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
            let page = find_page_mut(project, composition_id, page_id)?;
            let Some(existing) = page.layers.get(*index) else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer remove index {index} out of bounds"),
                });
            };
            if existing.id != *layer_id {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer id mismatch at index {index}"),
                });
            }
            let _ = page.layers.remove(*index);
            Ok(())
        }
        DiffOp::LayerTransformed {
            composition_id,
            page_id,
            layer_id,
            old_transform: _,
            new_transform,
        } => {
            let page = find_page_mut(project, composition_id, page_id)?;
            let layer = page
                .layers
                .iter_mut()
                .find(|l| l.id == *layer_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("layer `{layer_id}` not found"),
                })?;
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
            let page = find_page_mut(project, composition_id, page_id)?;
            if *from_index >= page.layers.len() || *to_index >= page.layers.len() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer reorder indices {from_index} -> {to_index} out of bounds"),
                });
            }
            let Some(existing) = page.layers.get(*from_index) else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer reorder source index {from_index} out of bounds"),
                });
            };
            if existing.id != *layer_id {
                return Err(DaemonError::MirrorApply {
                    reason: format!("layer id mismatch at reorder index {from_index}"),
                });
            }
            let layer = page.layers.remove(*from_index);
            page.layers.insert(*to_index, layer);
            Ok(())
        }
        DiffOp::LayerVisibilityChanged {
            composition_id,
            page_id,
            layer_id,
            old_visible: _,
            new_visible,
        } => {
            let page = find_page_mut(project, composition_id, page_id)?;
            let layer = page
                .layers
                .iter_mut()
                .find(|l| l.id == *layer_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("layer `{layer_id}` not found"),
                })?;
            layer.visible = *new_visible;
            Ok(())
        }
        DiffOp::LayerLockChanged {
            composition_id,
            page_id,
            layer_id,
            old_locked: _,
            new_locked,
        } => {
            let page = find_page_mut(project, composition_id, page_id)?;
            let layer = page
                .layers
                .iter_mut()
                .find(|l| l.id == *layer_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("layer `{layer_id}` not found"),
                })?;
            layer.locked = *new_locked;
            Ok(())
        }
        DiffOp::DocumentReplaced {
            previous: _,
            next,
            previous_copy_docs,
            next_copy_docs,
        } => {
            if let Some(docs) = copy_docs {
                for (path, expected_old) in previous_copy_docs {
                    if docs.get(path) != Some(expected_old) {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "copy doc `{path}` diverged before DocumentReplaced"
                            ),
                        });
                    }
                }
                for path in next_copy_docs.keys() {
                    if !previous_copy_docs.contains_key(path) && docs.contains_key(path) {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "copy doc `{path}` unexpectedly exists before DocumentReplaced"
                            ),
                        });
                    }
                }
                for path in previous_copy_docs.keys() {
                    if !next_copy_docs.contains_key(path) {
                        let _ = docs.remove(path);
                    }
                }
                for (path, new_content) in next_copy_docs {
                    docs.insert(path.clone(), new_content.clone());
                }
            }
            *project = (**next).clone();
            Ok(())
        }
        DiffOp::CopyDocCreated {
            deliverable_id,
            copy_doc,
            content,
        } => {
            let path_in_use = project.deliverables.values().any(|d| {
                d.copy_docs
                    .iter()
                    .any(|existing| existing.path == copy_doc.path)
            });
            if path_in_use {
                return Err(DaemonError::MirrorApply {
                    reason: format!("copy doc path `{}` already exists", copy_doc.path),
                });
            }
            let deliv = project.deliverables.get_mut(deliverable_id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("deliverable `{deliverable_id}` not found"),
                }
            })?;
            if deliv
                .copy_docs
                .iter()
                .any(|existing| existing.id == copy_doc.id)
            {
                return Err(DaemonError::MirrorApply {
                    reason: format!("copy doc `{}` already exists", copy_doc.id),
                });
            }
            deliv.copy_docs.push(copy_doc.clone());
            if let Some(docs) = copy_docs {
                if docs.contains_key(&copy_doc.path) {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc content for `{}` already exists", copy_doc.path),
                    });
                }
                docs.insert(copy_doc.path.clone(), content.clone());
            }
            Ok(())
        }
        DiffOp::CopyDocRemoved {
            deliverable_id,
            copy_doc_id,
            path,
        } => {
            let deliv = project.deliverables.get_mut(deliverable_id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("deliverable `{deliverable_id}` not found"),
                }
            })?;
            let Some(pos) = deliv
                .copy_docs
                .iter()
                .position(|existing| existing.id == *copy_doc_id)
            else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("copy doc `{copy_doc_id}` not found"),
                });
            };
            let matches_path = deliv
                .copy_docs
                .get(pos)
                .is_some_and(|existing| existing.path == *path);
            if !matches_path {
                return Err(DaemonError::MirrorApply {
                    reason: format!("copy doc `{copy_doc_id}` path mismatch during removal"),
                });
            }
            let _ = deliv.copy_docs.remove(pos);
            if let Some(docs) = copy_docs
                && docs.remove(path).is_none()
            {
                return Err(DaemonError::MirrorApply {
                    reason: format!("copy doc content for `{path}` missing during removal"),
                });
            }
            Ok(())
        }
        DiffOp::CompositionResized {
            composition_id,
            old_dimensions: _,
            new_dimensions,
        } => {
            let comp = project
                .compositions
                .get_mut(composition_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("composition `{composition_id}` not found"),
                })?;
            match (&mut comp.body, new_dimensions) {
                (
                    CompositionKind::Static { pages },
                    CompositionDimensions::Static { pages: new_pages },
                ) => {
                    if pages.len() != new_pages.len() {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` page count mismatch during resize"
                            ),
                        });
                    }
                    for (page, new_p) in pages.iter_mut().zip(new_pages.iter()) {
                        if page.id != new_p.page_id {
                            return Err(DaemonError::MirrorApply {
                                reason: format!(
                                    "composition `{composition_id}` page id mismatch during resize"
                                ),
                            });
                        }
                        page.width = new_p.width;
                        page.height = new_p.height;
                    }
                    Ok(())
                }
                (
                    CompositionKind::Timed { timeline },
                    CompositionDimensions::Timed { width, height },
                ) => {
                    timeline.width = *width;
                    timeline.height = *height;
                    Ok(())
                }
                (
                    CompositionKind::Static { .. },
                    CompositionDimensions::Timed { .. },
                )
                | (
                    CompositionKind::Timed { .. },
                    CompositionDimensions::Static { .. },
                ) => Err(DaemonError::MirrorApply {
                    reason: format!("composition `{composition_id}` kind mismatch during resize"),
                }),
            }
        }
        DiffOp::ProjectExtUpdated {
            namespace,
            old_value: _,
            new_value,
        } => {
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
            if project.variables.contains_key(&variable.id) {
                return Err(DaemonError::MirrorApply {
                    reason: format!("variable `{}` already exists in mirror", variable.id),
                });
            }
            project
                .variables
                .insert(variable.id.clone(), variable.clone());
            Ok(())
        }
        DiffOp::VariableRemoved { variable_id } => {
            if project.variables.remove(variable_id).is_none() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("variable `{variable_id}` not found"),
                });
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
            let existing = project.variables.get_mut(variable_id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("variable `{variable_id}` not found"),
                }
            })?;
            if existing.value != *old_value || existing.ext != *old_ext {
                return Err(DaemonError::MirrorApply {
                    reason: format!("variable `{variable_id}` state diverged in mirror"),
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
                return Err(DaemonError::MirrorApply {
                    reason: format!(
                        "layer variable binding `{composition_id}/{page_id}/{layer_id}:{property}` diverged in mirror"
                    ),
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
            if let Some(docs) = copy_docs {
                if docs.get(path) != old_content.as_ref() {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("copy doc `{path}` content diverged from mirror"),
                    });
                }
                match new_content {
                    Some(content) => {
                        docs.insert(path.clone(), content.clone());
                    }
                    None => {
                        let _ = docs.remove(path);
                    }
                }
            }
            Ok(())
        }
        DiffOp::TranscriptRegistered { transcript } => {
            project
                .transcripts
                .insert(transcript.id.clone(), transcript.clone());
            Ok(())
        }
        DiffOp::TranscriptRemoved { transcript_id } => {
            let _ = project.transcripts.remove(transcript_id);
            if let Some(docs) = transcript_docs {
                let _ = docs.remove(transcript_id);
            }
            Ok(())
        }
        DiffOp::TranscriptDocsUpdated { updates } => {
            op.validate().map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
            if let Some(docs) = transcript_docs {
                let mut staged: Vec<(String, Option<TranscriptDocument>)> =
                    Vec::with_capacity(updates.len());
                for (transcript_id, delta) in updates {
                    let next_doc =
                        delta
                            .apply(docs.get(transcript_id))
                            .map_err(|err| DaemonError::MirrorApply {
                                reason: format!(
                                    "transcript `{transcript_id}` document diverged in mirror: {err}"
                                ),
                            })?;
                    staged.push((transcript_id.clone(), next_doc));
                }
                for (transcript_id, next_doc) in staged {
                    match next_doc {
                        Some(doc) => {
                            docs.insert(transcript_id, doc);
                        }
                        None => {
                            let _ = docs.remove(&transcript_id);
                        }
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
            let timeline = find_timeline_mut(project, composition_id)?;
            if *index > timeline.tracks.len() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("track insert index {index} out of bounds"),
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
            let timeline = find_timeline_mut(project, composition_id)?;
            let Some(existing) = timeline.tracks.get(*index) else {
                return Err(DaemonError::MirrorApply {
                    reason: format!("track remove index {index} out of bounds"),
                });
            };
            if existing.id != *track_id {
                return Err(DaemonError::MirrorApply {
                    reason: format!("track id mismatch at index {index}"),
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
        } => {
            let timeline = find_timeline_mut(project, composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|t| t.id == *track_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("track `{track_id}` not found"),
                })?;
            let clip = track
                .clips
                .iter_mut()
                .find(|c| c.id == *clip_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("clip `{clip_id}` not found"),
                })?;
            if clip.timeline_in != *old_timeline_in
                || clip.duration != *old_duration
                || clip.source_in != *old_source_in
            {
                return Err(DaemonError::MirrorApply {
                    reason: format!("clip `{clip_id}` timing diverged in mirror"),
                });
            }
            clip.timeline_in = *new_timeline_in;
            clip.duration = *new_duration;
            clip.source_in = *new_source_in;
            Ok(())
        }
        DiffOp::ClipSplit {
            composition_id,
            track_id,
            clip_id,
            clip_index,
            old_duration,
            left_duration,
            right_clip,
        } => {
            let timeline = find_timeline_mut(project, composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|t| t.id == *track_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("track `{track_id}` not found"),
                })?;
            let clip = track.clips.get_mut(*clip_index).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("clip split index {clip_index} out of bounds"),
                }
            })?;
            if clip.id != *clip_id || clip.duration != *old_duration {
                return Err(DaemonError::MirrorApply {
                    reason: format!("clip `{clip_id}` diverged in mirror during split"),
                });
            }
            clip.duration = *left_duration;
            track
                .clips
                .insert(clip_index.saturating_add(1), right_clip.clone());
            Ok(())
        }
        DiffOp::ClipSplitReverted {
            composition_id,
            track_id,
            clip_id,
            clip_index,
            left_duration,
            restored_duration,
            right_clip_id,
        } => {
            let timeline = find_timeline_mut(project, composition_id)?;
            let track = timeline
                .tracks
                .iter_mut()
                .find(|t| t.id == *track_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("track `{track_id}` not found"),
                })?;
            let right_index = clip_index.saturating_add(1);
            let left_ok = track
                .clips
                .get(*clip_index)
                .is_some_and(|c| c.id == *clip_id && c.duration == *left_duration);
            let right_ok = track
                .clips
                .get(right_index)
                .is_some_and(|c| c.id == *right_clip_id);
            if !left_ok || !right_ok {
                return Err(DaemonError::MirrorApply {
                    reason: format!("split clip pair `{clip_id}`/`{right_clip_id}` diverged in mirror"),
                });
            }
            let _ = track.clips.remove(right_index);
            if let Some(left) = track.clips.get_mut(*clip_index) {
                left.duration = *restored_duration;
            }
            Ok(())
        }
        DiffOp::ClipMoved {
            composition_id,
            from_track_id,
            from_index,
            to_track_id,
            to_index,
            clip_id,
            old_timeline_in,
            new_timeline_in,
        } => {
            let timeline = find_timeline_mut(project, composition_id)?;
            let from_track_idx = timeline
                .tracks
                .iter()
                .position(|t| t.id == *from_track_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("source track `{from_track_id}` not found"),
                })?;
            let to_track_idx = timeline
                .tracks
                .iter()
                .position(|t| t.id == *to_track_id)
                .ok_or_else(|| DaemonError::MirrorApply {
                    reason: format!("target track `{to_track_id}` not found"),
                })?;
            let target_len_after_remove = {
                let to_track =
                    timeline
                        .tracks
                        .get(to_track_idx)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("target track `{to_track_id}` not found"),
                        })?;
                if from_track_idx == to_track_idx {
                    to_track.clips.len().saturating_sub(1)
                } else {
                    to_track.clips.len()
                }
            };
            if *to_index > target_len_after_remove {
                return Err(DaemonError::MirrorApply {
                    reason: format!("clip move target index {to_index} out of bounds"),
                });
            }
            let mut clip = {
                let from_track =
                    timeline
                        .tracks
                        .get_mut(from_track_idx)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("source track `{from_track_id}` not found"),
                        })?;
                let existing = from_track.clips.get(*from_index).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!("clip move source index {from_index} out of bounds"),
                    }
                })?;
                if existing.id != *clip_id || existing.timeline_in != *old_timeline_in {
                    return Err(DaemonError::MirrorApply {
                        reason: format!("clip `{clip_id}` diverged in mirror during move"),
                    });
                }
                from_track.clips.remove(*from_index)
            };
            clip.timeline_in = *new_timeline_in;
            let to_track =
                timeline
                    .tracks
                    .get_mut(to_track_idx)
                    .ok_or_else(|| DaemonError::MirrorApply {
                        reason: format!("target track `{to_track_id}` not found"),
                    })?;
            to_track.clips.insert(*to_index, clip);
            Ok(())
        }
        DiffOp::TimelineRippleApplied {
            composition_id,
            removed_range: _,
            track_transitions,
            audio_track_transitions,
        } => {
            // Pre-validate timeline and audio track targets before mutating the mirror.
            let mut track_indices = Vec::with_capacity(track_transitions.len());
            {
                let timeline = find_timeline_mut(project, composition_id)?;
                for transition in track_transitions {
                    let track_idx = timeline
                        .tracks
                        .iter()
                        .position(|t| t.id == transition.track_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("track `{}` not found", transition.track_id),
                        })?;
                    let track =
                        timeline
                            .tracks
                            .get(track_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", transition.track_id),
                            })?;
                    if track.clips != transition.old_clips {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "track `{}` clips diverged in mirror during ripple",
                                transition.track_id
                            ),
                        });
                    }
                    track_indices.push(track_idx);
                }
            }

            let mut audio_track_indices = Vec::with_capacity(audio_track_transitions.len());
            if !audio_track_transitions.is_empty() {
                let audio_tracks = project.audio_tracks.get(composition_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{composition_id}` audio tracks not found in mirror"
                        ),
                    }
                })?;
                for transition in audio_track_transitions {
                    let audio_idx = audio_tracks
                        .iter()
                        .position(|t| t.id == transition.track_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("audio track `{}` not found", transition.track_id),
                        })?;
                    let audio_track =
                        audio_tracks
                            .get(audio_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!(
                                    "audio track `{}` not found",
                                    transition.track_id
                                ),
                            })?;
                    if audio_track.clips != transition.old_clips {
                        return Err(DaemonError::MirrorApply {
                            reason: format!(
                                "audio track `{}` clips diverged in mirror during ripple",
                                transition.track_id
                            ),
                        });
                    }
                    audio_track_indices.push(audio_idx);
                }
            }

            {
                let timeline = find_timeline_mut(project, composition_id)?;
                for (track_idx, transition) in track_indices.into_iter().zip(track_transitions.iter()) {
                    let track =
                        timeline
                            .tracks
                            .get_mut(track_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", transition.track_id),
                            })?;
                    track.clips = transition.new_clips.clone();
                }
            }

            if !audio_track_transitions.is_empty() {
                let audio_tracks =
                    project.audio_tracks.get_mut(composition_id).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        }
                    })?;
                for (audio_idx, transition) in audio_track_indices
                    .into_iter()
                    .zip(audio_track_transitions.iter())
                {
                    let audio_track = audio_tracks.get_mut(audio_idx).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!("audio track `{}` not found", transition.track_id),
                        }
                    })?;
                    audio_track.clips = transition.new_clips.clone();
                }
            }

            Ok(())
        }
        DiffOp::TranscriptCutApplied {
            composition_id,
            transcript_id,
            removed_ranges,
            transcript_removed_ranges,
            old_timeline_duration,
            new_timeline_duration,
            track_deltas,
            audio_track_deltas,
            old_transcript_asset,
            new_transcript_asset,
            removed_words,
            reverted,
        } => {
            op.validate().map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
            let existing_asset = project.transcripts.get(transcript_id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("transcript `{transcript_id}` not found in mirror"),
                }
            })?;
            if existing_asset != old_transcript_asset.as_ref() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("transcript `{transcript_id}` asset diverged in mirror"),
                });
            }

            let rebuilt_doc = if let Some(docs) = transcript_docs.as_deref() {
                let existing_doc = docs.get(transcript_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "transcript `{transcript_id}` document missing in mirror during cut"
                        ),
                    }
                })?;
                let next_doc = apply_transcript_words_delta(
                    existing_doc,
                    transcript_removed_ranges,
                    removed_words,
                    *reverted,
                )
                .map_err(|err| DaemonError::MirrorApply {
                    reason: format!(
                        "transcript `{transcript_id}` delta failed in mirror: {err}"
                    ),
                })?;
                let rendered = next_doc.to_json_pretty().map_err(|err| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "rebuilt transcript `{transcript_id}` failed serialization in mirror: {err}"
                        ),
                    }
                })?;
                if next_doc.words.len() != new_transcript_asset.word_count as usize
                    || next_doc.duration() != new_transcript_asset.duration
                    || sha256_bytes(rendered.as_bytes()) != new_transcript_asset.sha256
                {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "rebuilt transcript `{transcript_id}` checksum diverged in mirror"
                        ),
                    });
                }
                Some(next_doc)
            } else {
                None
            };

            let mut staged_tracks: Vec<(usize, Vec<Clip>)> =
                Vec::with_capacity(track_deltas.len());
            {
                let timeline = find_timeline_mut(project, composition_id)?;
                if timeline.duration != *old_timeline_duration {
                    return Err(DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{composition_id}` timeline duration diverged in mirror"
                        ),
                    });
                }
                for delta in track_deltas {
                    let track_idx = timeline
                        .tracks
                        .iter()
                        .position(|t| t.id == delta.track_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("track `{}` not found", delta.track_id),
                        })?;
                    let track =
                        timeline
                            .tracks
                            .get(track_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!("track `{}` not found", delta.track_id),
                            })?;
                    let next_clips = apply_track_clips_delta(
                        &track.clips,
                        track.kind,
                        transcript_id,
                        removed_ranges,
                        transcript_removed_ranges,
                        delta,
                        *reverted,
                    )
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: format!(
                            "track `{}` clips diverged in mirror during transcript cut: {err}",
                            delta.track_id
                        ),
                    })?;
                    staged_tracks.push((track_idx, next_clips));
                }
            }

            let mut staged_audio_tracks: Vec<(usize, Vec<AudioClip>)> =
                Vec::with_capacity(audio_track_deltas.len());
            if !audio_track_deltas.is_empty() {
                let audio_tracks = project.audio_tracks.get(composition_id).ok_or_else(|| {
                    DaemonError::MirrorApply {
                        reason: format!(
                            "composition `{composition_id}` audio tracks not found in mirror"
                        ),
                    }
                })?;
                for delta in audio_track_deltas {
                    let audio_idx = audio_tracks
                        .iter()
                        .position(|t| t.id == delta.track_id)
                        .ok_or_else(|| DaemonError::MirrorApply {
                            reason: format!("audio track `{}` not found", delta.track_id),
                        })?;
                    let audio_track =
                        audio_tracks
                            .get(audio_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: format!(
                                    "audio track `{}` not found",
                                    delta.track_id
                                ),
                            })?;
                    let next_clips = apply_audio_track_clips_delta(
                        &audio_track.clips,
                        removed_ranges,
                        delta,
                        *reverted,
                    )
                    .map_err(|err| DaemonError::MirrorApply {
                        reason: format!(
                            "audio track `{}` clips diverged in mirror during transcript cut: {err}",
                            delta.track_id
                        ),
                    })?;
                    staged_audio_tracks.push((audio_idx, next_clips));
                }
            }

            {
                let timeline = find_timeline_mut(project, composition_id)?;
                timeline.duration = *new_timeline_duration;
                for (track_idx, next_clips) in staged_tracks {
                    let track =
                        timeline
                            .tracks
                            .get_mut(track_idx)
                            .ok_or_else(|| DaemonError::MirrorApply {
                                reason: "track disappeared during mirror transcript cut"
                                    .to_string(),
                            })?;
                    track.clips = next_clips;
                }
            }

            if !staged_audio_tracks.is_empty() {
                let audio_tracks =
                    project.audio_tracks.get_mut(composition_id).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: format!(
                                "composition `{composition_id}` audio tracks not found in mirror"
                            ),
                        }
                    })?;
                for (audio_idx, next_clips) in staged_audio_tracks {
                    let audio_track = audio_tracks.get_mut(audio_idx).ok_or_else(|| {
                        DaemonError::MirrorApply {
                            reason: "audio track disappeared during mirror transcript cut"
                                .to_string(),
                        }
                    })?;
                    audio_track.clips = next_clips;
                }
            }

            project
                .transcripts
                .insert(transcript_id.clone(), (**new_transcript_asset).clone());
            if let Some(docs) = transcript_docs
                && let Some(next_doc) = rebuilt_doc
            {
                docs.insert(transcript_id.clone(), next_doc);
            }
            Ok(())
        }
        DiffOp::SmartMediaAdded { media } => {
            op.validate().map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
            if project.media.contains_key(&media.id) {
                return Err(DaemonError::MirrorApply {
                    reason: format!("smart media `{}` already exists in mirror", media.id),
                });
            }
            project.media.insert(media.id.clone(), media.clone());
            Ok(())
        }
        DiffOp::SmartMediaRemoved { media_id } => {
            op.validate().map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
            if project.media.remove(media_id).is_none() {
                return Err(DaemonError::MirrorApply {
                    reason: format!("smart media `{media_id}` not found in mirror"),
                });
            }
            Ok(())
        }
        DiffOp::SmartMediaUpdated {
            old_media,
            new_media,
        } => {
            op.validate().map_err(|err| DaemonError::MirrorApply {
                reason: err.to_string(),
            })?;
            let existing = project.media.get_mut(&old_media.id).ok_or_else(|| {
                DaemonError::MirrorApply {
                    reason: format!("smart media `{}` not found in mirror", old_media.id),
                }
            })?;
            if existing != old_media {
                return Err(DaemonError::MirrorApply {
                    reason: format!("smart media `{}` state diverged in mirror", old_media.id),
                });
            }
            *existing = new_media.clone();
            Ok(())
        }
    }
}
