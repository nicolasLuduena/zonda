use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_doc::{AudioClip, Clip, CompositionKind, Layer, LayerProperty, Project, VariableId};

use crate::error::ProtoError;

/// Maximum UTF-8 byte length accepted for a [`SnapshotId`].
pub const MAX_SNAPSHOT_ID_BYTES: usize = 64;

/// Canonical identifier for a Time Travel Snapshot in `.zonda/history.db` (for example `snap-000001`).
pub type SnapshotId = String;

/// Validates a [`SnapshotId`] so it is non-empty, within 64 bytes, begins with an ASCII
/// alphanumeric character, and contains only ASCII letters, digits, `-`, or `_` (blocking path
/// traversal segments, separators, whitespace, control characters, and NUL bytes).
pub fn validate_snapshot_id(snapshot_id: &str) -> Result<&str, ProtoError> {
    if snapshot_id.is_empty() {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id cannot be empty",
        });
    }
    if snapshot_id.len() > MAX_SNAPSHOT_ID_BYTES {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id exceeds maximum length (64 bytes)",
        });
    }
    if snapshot_id.contains('\0') {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id cannot contain NUL bytes",
        });
    }
    if snapshot_id.contains('/') || snapshot_id.contains('\\') || snapshot_id.contains("..") {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id cannot contain path separators or traversal segments",
        });
    }
    let mut chars = snapshot_id.chars();
    let Some(first) = chars.next() else {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id cannot be empty",
        });
    };
    if !first.is_ascii_alphanumeric() {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id must start with an ASCII letter or digit",
        });
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return Err(ProtoError::InvalidField {
            field: "snapshot_id",
            reason: "snapshot_id may contain only ASCII letters, digits, '-' and '_'",
        });
    }
    Ok(snapshot_id)
}

/// Sorted sets of added, modified, and removed identifiers for one domain entity kind in a
/// [`TurnDiffSummary`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityDiffIds {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modified: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl EntityDiffIds {
    /// Returns `true` when no identifiers were added, modified, or removed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }

    /// Returns the total count of added, modified, and removed identifiers.
    pub fn total_count(&self) -> usize {
        self.added
            .len()
            .saturating_add(self.modified.len())
            .saturating_add(self.removed.len())
    }
}

/// Deterministic structural summary of what changed between a turn's pre-turn and post-turn
/// Time Travel Snapshots across Deliverables, Layers, Clips, Variables, and Copy Docs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnDiffSummary {
    #[serde(default, skip_serializing_if = "EntityDiffIds::is_empty")]
    pub deliverables: EntityDiffIds,
    #[serde(default, skip_serializing_if = "EntityDiffIds::is_empty")]
    pub layers: EntityDiffIds,
    #[serde(default, skip_serializing_if = "EntityDiffIds::is_empty")]
    pub clips: EntityDiffIds,
    #[serde(default, skip_serializing_if = "EntityDiffIds::is_empty")]
    pub variables: EntityDiffIds,
    #[serde(default, skip_serializing_if = "EntityDiffIds::is_empty")]
    pub copy_docs: EntityDiffIds,
}

impl TurnDiffSummary {
    /// Returns `true` when every entity diff bucket is empty.
    pub fn is_empty(&self) -> bool {
        let Self {
            deliverables,
            layers,
            clips,
            variables,
            copy_docs,
        } = self;
        deliverables.is_empty()
            && layers.is_empty()
            && clips.is_empty()
            && variables.is_empty()
            && copy_docs.is_empty()
    }

    /// Returns the sum of all added, modified, and removed entries across every category.
    pub fn total_changes(&self) -> usize {
        let Self {
            deliverables,
            layers,
            clips,
            variables,
            copy_docs,
        } = self;
        deliverables
            .total_count()
            .saturating_add(layers.total_count())
            .saturating_add(clips.total_count())
            .saturating_add(variables.total_count())
            .saturating_add(copy_docs.total_count())
    }
}

/// Links a mutating AI agent turn in `.zonda/chats/` to its immutable pre-turn and post-turn
/// `.zonda/history.db` Time Travel Snapshots and revision span (`pre_revision -> post_revision`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnSnapshotLink {
    pub pre_snapshot_id: SnapshotId,
    pub post_snapshot_id: SnapshotId,
    pub pre_revision: u64,
    pub post_revision: u64,
}

impl TurnSnapshotLink {
    /// Validates both snapshot identifiers and ensures this link represents a forward mutation
    /// (`pre_revision < post_revision` and `pre_snapshot_id != post_snapshot_id`).
    pub fn validate(&self) -> Result<(), ProtoError> {
        let Self {
            pre_snapshot_id,
            post_snapshot_id,
            pre_revision,
            post_revision,
        } = self;
        validate_snapshot_id(pre_snapshot_id)?;
        validate_snapshot_id(post_snapshot_id)?;
        if pre_snapshot_id == post_snapshot_id {
            return Err(ProtoError::InvalidField {
                field: "post_snapshot_id",
                reason: "pre_snapshot_id and post_snapshot_id must be distinct",
            });
        }
        if post_revision <= pre_revision {
            return Err(ProtoError::InvalidField {
                field: "post_revision",
                reason: "post_revision must be strictly greater than pre_revision",
            });
        }
        Ok(())
    }
}

#[derive(PartialEq)]
enum ClipEntry<'a> {
    Timeline(&'a Clip),
    Audio(&'a AudioClip),
}

fn diff_maps<V: PartialEq>(
    before: &BTreeMap<String, V>,
    after: &BTreeMap<String, V>,
) -> EntityDiffIds {
    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();

    for (key, before_val) in before {
        match after.get(key) {
            Some(after_val) => {
                if before_val != after_val {
                    modified.push(key.clone());
                }
            }
            None => removed.push(key.clone()),
        }
    }
    for key in after.keys() {
        if !before.contains_key(key) {
            added.push(key.clone());
        }
    }

    EntityDiffIds {
        added,
        modified,
        removed,
    }
}

type LayerBindingMap<'a> = BTreeMap<LayerProperty, &'a VariableId>;
type LayerOccurrences<'a> = BTreeMap<(String, String), (&'a Layer, LayerBindingMap<'a>)>;

fn collect_layers<'a>(project: &'a Project) -> BTreeMap<String, LayerOccurrences<'a>> {
    let mut bindings_by_target: BTreeMap<(&'a str, &'a str, &'a str), LayerBindingMap<'a>> =
        BTreeMap::new();
    for binding in &project.variable_bindings {
        let key = (
            binding.composition_id.as_str(),
            binding.page_id.as_str(),
            binding.layer_id.as_str(),
        );
        bindings_by_target
            .entry(key)
            .or_default()
            .insert(binding.property, &binding.variable_id);
    }

    let mut out: BTreeMap<String, LayerOccurrences<'a>> = BTreeMap::new();
    for (comp_id, comp) in &project.compositions {
        match &comp.body {
            CompositionKind::Static { pages } => {
                for page in pages {
                    for layer in &page.layers {
                        let bindings = bindings_by_target
                            .get(&(comp_id.as_str(), page.id.as_str(), layer.id.as_str()))
                            .cloned()
                            .unwrap_or_default();
                        out.entry(layer.id.clone())
                            .or_default()
                            .insert((comp_id.clone(), page.id.clone()), (layer, bindings));
                    }
                }
            }
            CompositionKind::Timed { timeline: _ } => {}
        }
    }
    out
}

/// Identifies surviving layers whose relative z-order on the same `(composition_id, page_id)`
/// changed (e.g. via `Command::ReorderLayer`), without false-positively flagging untouched
/// siblings when another layer is added or removed at a lower z-index.
fn collect_reordered_layer_ids(before: &Project, after: &Project) -> BTreeSet<String> {
    let mut reordered = BTreeSet::new();
    for (comp_id, before_comp) in &before.compositions {
        let (
            CompositionKind::Static {
                pages: before_pages,
            },
            Some(CompositionKind::Static { pages: after_pages }),
        ) = (
            &before_comp.body,
            after.compositions.get(comp_id).map(|c| &c.body),
        )
        else {
            continue;
        };
        for before_page in before_pages {
            let Some(after_page) = after_pages.iter().find(|p| p.id == before_page.id) else {
                continue;
            };
            let before_ids: BTreeSet<&str> =
                before_page.layers.iter().map(|l| l.id.as_str()).collect();
            let after_ids: BTreeSet<&str> =
                after_page.layers.iter().map(|l| l.id.as_str()).collect();
            let surviving_before: Vec<&str> = before_page
                .layers
                .iter()
                .map(|l| l.id.as_str())
                .filter(|id| after_ids.contains(id))
                .collect();
            let surviving_after: Vec<&str> = after_page
                .layers
                .iter()
                .map(|l| l.id.as_str())
                .filter(|id| before_ids.contains(id))
                .collect();
            for (b_id, a_id) in surviving_before.iter().zip(surviving_after.iter()) {
                if b_id != a_id {
                    reordered.insert((*b_id).to_string());
                    reordered.insert((*a_id).to_string());
                }
            }
        }
    }
    reordered
}

type ClipOccurrences<'a> = BTreeMap<(String, String), ClipEntry<'a>>;

fn collect_clips<'a>(project: &'a Project) -> BTreeMap<String, ClipOccurrences<'a>> {
    let mut out: BTreeMap<String, ClipOccurrences<'a>> = BTreeMap::new();
    for (comp_id, comp) in &project.compositions {
        match &comp.body {
            CompositionKind::Timed { timeline } => {
                for track in &timeline.tracks {
                    for clip in &track.clips {
                        out.entry(clip.id.clone())
                            .or_default()
                            .insert((comp_id.clone(), track.id.clone()), ClipEntry::Timeline(clip));
                    }
                }
            }
            CompositionKind::Static { pages: _ } => {}
        }
    }
    for (comp_id, tracks) in &project.audio_tracks {
        for track in tracks {
            for clip in &track.clips {
                out.entry(clip.id.clone())
                    .or_default()
                    .insert((comp_id.clone(), track.id.clone()), ClipEntry::Audio(clip));
            }
        }
    }
    out
}

fn diff_variables(before: &Project, after: &Project) -> EntityDiffIds {
    let before_map: BTreeMap<String, _> = before
        .variables
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v))
        .collect();
    let after_map: BTreeMap<String, _> = after
        .variables
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v))
        .collect();
    diff_maps(&before_map, &after_map)
}

/// Computes a deterministic [`TurnDiffSummary`] comparing `(before_project, before_copy_docs)`
/// against `(after_project, after_copy_docs)` across Deliverables, Layers (including variable
/// binding edits), timed/audio Clips, Variables, and Copy Doc paths.
pub fn compute_turn_diff_summary(
    before_project: &Project,
    before_copy_docs: &BTreeMap<String, String>,
    after_project: &Project,
    after_copy_docs: &BTreeMap<String, String>,
) -> TurnDiffSummary {
    let deliverables = diff_maps(&before_project.deliverables, &after_project.deliverables);
    let mut layers = diff_maps(&collect_layers(before_project), &collect_layers(after_project));
    let reordered_layers = collect_reordered_layer_ids(before_project, after_project);
    if !reordered_layers.is_empty() {
        let mut modified: BTreeSet<String> = layers.modified.into_iter().collect();
        modified.extend(reordered_layers);
        layers.modified = modified.into_iter().collect();
    }
    let clips = diff_maps(&collect_clips(before_project), &collect_clips(after_project));
    let variables = diff_variables(before_project, after_project);
    let copy_docs = diff_maps(before_copy_docs, after_copy_docs);

    TurnDiffSummary {
        deliverables,
        layers,
        clips,
        variables,
        copy_docs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{ColorRgba, Composition, LayerKind, Page, TextAlignment, TextStyle, Transform2D};

    fn make_text_layer(id: &str, text: &str) -> Layer {
        Layer {
            id: id.to_string(),
            name: id.to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D::identity(),
            content: LayerKind::Text {
                text: text.to_string(),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "Inter".to_string(),
                    font_size: 24.0,
                    font_weight: 600,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Left,
                    max_width: None,
                },
            },
        }
    }

    #[test]
    fn compute_turn_diff_summary_reports_reordered_layers_and_copy_doc_changes() {
        let mut before = Project::new("Diff Test", "2026-12-20T00:00:00Z").expect("project");
        before.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Comp 1".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![
                            make_text_layer("layer-a", "A"),
                            make_text_layer("layer-b", "B"),
                            make_text_layer("layer-c", "C"),
                        ],
                    }],
                },
            },
        );

        let mut after = before.clone();
        if let Some(Composition {
            body: CompositionKind::Static { pages },
            ..
        }) = after.compositions.get_mut("comp-1")
        {
            pages[0].layers.swap(0, 1);
        }

        let mut before_docs = BTreeMap::new();
        before_docs.insert("docs/keep.md".to_string(), "same".to_string());
        before_docs.insert("docs/edit.md".to_string(), "old".to_string());
        before_docs.insert("docs/drop.md".to_string(), "bye".to_string());

        let mut after_docs = BTreeMap::new();
        after_docs.insert("docs/keep.md".to_string(), "same".to_string());
        after_docs.insert("docs/edit.md".to_string(), "new".to_string());
        after_docs.insert("docs/add.md".to_string(), "hi".to_string());

        let summary = compute_turn_diff_summary(&before, &before_docs, &after, &after_docs);
        assert_eq!(
            summary.layers.modified,
            vec!["layer-a".to_string(), "layer-b".to_string()],
            "reordering layer-a and layer-b must mark both modified while leaving layer-c untouched"
        );
        assert!(summary.layers.added.is_empty());
        assert!(summary.layers.removed.is_empty());
        assert_eq!(summary.copy_docs.added, vec!["docs/add.md".to_string()]);
        assert_eq!(summary.copy_docs.modified, vec!["docs/edit.md".to_string()]);
        assert_eq!(summary.copy_docs.removed, vec!["docs/drop.md".to_string()]);
    }
}
