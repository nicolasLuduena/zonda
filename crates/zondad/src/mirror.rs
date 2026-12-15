use std::path::{Path, PathBuf};

use zonda_doc::{CompositionKind, Page, Project, Timeline};
use zonda_proto::{CompositionDimensions, DiffOp, DocumentDiff};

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
}

impl DocumentMirror {
    /// Initializes a mirror by fetching an authenticated full-state snapshot over HTTP.
    pub async fn baseline(client: &DaemonClient, project_dir: &Path) -> Result<Self, DaemonError> {
        let snapshot = client.snapshot(project_dir).await?;
        Ok(Self {
            project_dir: PathBuf::from(snapshot.project_dir),
            revision: snapshot.revision,
            project: snapshot.project,
        })
    }

    /// Constructs a mirror from explicit state (for restoring cached snapshots or testing gaps).
    pub fn from_parts(project_dir: PathBuf, revision: u64, project: Project) -> Self {
        Self {
            project_dir,
            revision,
            project,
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
            if apply_diff_ops(&mut staged, &diff.ops).is_ok() && staged.validate().is_ok() {
                self.project = staged;
                self.revision = revision;
                return Ok(MirrorSyncOutcome::Applied { revision });
            }
        }

        let snapshot = client.snapshot(&self.project_dir).await?;
        self.project = snapshot.project;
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
            WsServerMessage::Hello { .. } | WsServerMessage::AgentEvent { .. } => Ok(None),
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
                self.project = snapshot.project;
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

/// Applies validated `DocumentDiff` operations directly onto a local `Project` mirror.
pub fn apply_diff_ops(project: &mut Project, ops: &[DiffOp]) -> Result<(), DaemonError> {
    for op in ops {
        apply_single_op(project, op)?;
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

fn find_page_mut<'a>(
    project: &'a mut Project,
    composition_id: &str,
    page_id: &str,
) -> Result<&'a mut Page, DaemonError> {
    let comp =
        project
            .compositions
            .get_mut(composition_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!("composition `{composition_id}` not found"),
            })?;
    match &mut comp.body {
        CompositionKind::Static { pages } => pages
            .iter_mut()
            .find(|p| p.id == page_id)
            .ok_or_else(|| DaemonError::MirrorApply {
                reason: format!("page `{page_id}` not found in composition `{composition_id}`"),
            }),
        CompositionKind::Timed { timeline: _ } => Err(DaemonError::MirrorApply {
            reason: format!(
                "composition `{composition_id}` is timed; page operations require a static composition"
            ),
        }),
    }
}

fn apply_single_op(project: &mut Project, op: &DiffOp) -> Result<(), DaemonError> {
    match op {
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
        DiffOp::DocumentReplaced { previous: _, next } => {
            *project = (**next).clone();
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
            path: _,
            old_content: _,
            new_content: _,
        } => Ok(()),
        DiffOp::TranscriptRegistered { transcript } => {
            project
                .transcripts
                .insert(transcript.id.clone(), transcript.clone());
            Ok(())
        }
        DiffOp::TranscriptRemoved { transcript_id } => {
            let _ = project.transcripts.remove(transcript_id);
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
    }
}
