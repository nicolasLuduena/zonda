use std::collections::BTreeSet;

use thiserror::Error;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Layer, LayerKind, Page, Project, ShapeFill,
    ShapeGeometry, ShapeLayer, ShapeStroke, TimedShapeLayer, TrackKind, Transform2D,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{TICKS_PER_SECOND, Ticks};

use crate::i18n::{FluentArgs, I18nCatalog};

/// Visual content kind surfaced by each Layer row in the Left Sidebar tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerNodeKind {
    Image,
    Text,
    Shape,
}

impl LayerNodeKind {
    /// Returns the Fluent `.ftl` key for this Layer kind's compact badge (`Image` / `Text` / `Shape`).
    pub const fn badge_key(self) -> &'static str {
        match self {
            Self::Image => "layers-kind-image",
            Self::Text => "layers-kind-text",
            Self::Shape => "layers-kind-shape",
        }
    }

    /// Returns the Fluent `.ftl` key for this Layer kind's accessible label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Image => "layers-kind-image-label",
            Self::Text => "layers-kind-text-label",
            Self::Shape => "layers-kind-shape-label",
        }
    }
}

/// Quick-insert primitive presets for authoring flat geometric Shape layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuickShapePreset {
    Rect,
    RoundedRect,
    Ellipse,
    Line,
}

impl QuickShapePreset {
    pub const fn id_prefix(self) -> &'static str {
        match self {
            Self::Rect => "shape-rect",
            Self::RoundedRect => "shape-rounded",
            Self::Ellipse => "shape-ellipse",
            Self::Line => "shape-line",
        }
    }

    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Rect => "cmd-shape-insert-rect-title",
            Self::RoundedRect => "cmd-shape-insert-rounded-rect-title",
            Self::Ellipse => "cmd-shape-insert-ellipse-title",
            Self::Line => "cmd-shape-insert-line-title",
        }
    }
}

/// Stacking-order movement direction in the visual (front-to-back) Layer tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerReorderDirection {
    /// Bring forward / higher in visual stacking order (`doc_index + 1` in `Page::layers`).
    Up,
    /// Send backward / lower in visual stacking order (`doc_index - 1` in `Page::layers`).
    Down,
}

/// Read-only view model for a single [`Layer`] rendered inside a static [`Page`] group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerTreeEntry {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
    pub name: String,
    pub kind: LayerNodeKind,
    pub visible: bool,
    pub locked: bool,
    pub is_selected: bool,
    /// 0-based back-to-front painter's index inside `Page::layers`.
    pub doc_index: usize,
    /// 0-based top-to-bottom visual stacking rank (`0` = frontmost layer).
    pub stacking_rank: usize,
    /// Tree nesting depth under its parent [`Page`] container (`1`).
    pub depth: usize,
    pub can_move_up: bool,
    pub can_move_down: bool,
}

/// Read-only view model for a collapsible [`Page`] container node inside a static Composition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerPageGroup {
    pub composition_id: String,
    pub page_id: String,
    pub name: String,
    pub is_active_page: bool,
    pub is_collapsed: bool,
    pub total_layer_count: usize,
    /// Layers ordered front-to-back (`stacking_rank` 0..N).
    pub layers: Vec<LayerTreeEntry>,
}

impl LayerPageGroup {
    /// Returns visible child [`LayerTreeEntry`] nodes, or an empty slice when collapsed.
    pub fn visible_layers(&self) -> &[LayerTreeEntry] {
        if self.is_collapsed {
            &[]
        } else {
            &self.layers
        }
    }
}

/// Read-only view model for a [`zonda_doc::Clip`] nested inside a timed [`zonda_doc::Track`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedClipNode {
    pub track_id: String,
    pub clip_id: String,
    pub name: String,
    pub is_selected: bool,
    pub depth: usize,
}

/// Read-only view model for a collapsible [`zonda_doc::Track`] inside a timed Composition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedTrackGroup {
    pub track_id: String,
    pub name: String,
    pub kind: TrackKind,
    pub visible: bool,
    pub is_collapsed: bool,
    pub clips: Vec<TimedClipNode>,
}

/// Hierarchical contents of the active [`Composition`] rendered in the Layers sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompositionLayerHierarchy {
    Static { pages: Vec<LayerPageGroup> },
    Timed { tracks: Vec<TimedTrackGroup> },
}

/// Complete read-only Layers tree projection for the active [`Composition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCompositionLayerTree {
    pub composition_id: String,
    pub composition_name: String,
    pub total_layer_count: usize,
    pub hierarchy: CompositionLayerHierarchy,
}

/// Structured validation errors returned when constructing Layer sidebar Transactions.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum LayerTreeActionError {
    #[error("composition `{id}` not found in project")]
    CompositionNotFound { id: String },

    #[error("composition `{id}` is not a static composition")]
    CompositionNotStatic { id: String },

    #[error("page `{page_id}` not found in composition `{composition_id}`")]
    PageNotFound {
        composition_id: String,
        page_id: String,
    },

    #[error("layer `{layer_id}` not found on page `{page_id}` in composition `{composition_id}`")]
    LayerNotFound {
        composition_id: String,
        page_id: String,
        layer_id: String,
    },

    #[error("layer `{layer_id}` is locked and cannot be reordered")]
    LayerLocked { layer_id: String },

    #[error("layer `{layer_id}` cannot move {direction:?} beyond stacking bounds")]
    ReorderOutOfBounds {
        layer_id: String,
        direction: LayerReorderDirection,
    },

    #[error("failed to construct valid protocol transaction: {reason}")]
    Protocol { reason: String },
}

/// Maps a [`LayerTreeActionError`] into a localized Fluent string for UI error surfaces.
pub fn localize_layer_tree_action_error(
    catalog: &I18nCatalog,
    err: &LayerTreeActionError,
) -> String {
    match err {
        LayerTreeActionError::CompositionNotFound { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("layers-err-composition-not-found", &args)
        }
        LayerTreeActionError::CompositionNotStatic { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("layers-err-composition-not-static", &args)
        }
        LayerTreeActionError::PageNotFound {
            composition_id,
            page_id,
        } => {
            let mut args = FluentArgs::new();
            args.set("compId", composition_id.clone());
            args.set("pageId", page_id.clone());
            catalog.lookup_args("layers-err-page-not-found", &args)
        }
        LayerTreeActionError::LayerNotFound {
            composition_id,
            page_id,
            layer_id,
        } => {
            let mut args = FluentArgs::new();
            args.set("compId", composition_id.clone());
            args.set("pageId", page_id.clone());
            args.set("layerId", layer_id.clone());
            catalog.lookup_args("layers-err-layer-not-found", &args)
        }
        LayerTreeActionError::LayerLocked { layer_id } => {
            let mut args = FluentArgs::new();
            args.set("id", layer_id.clone());
            catalog.lookup_args("layers-err-layer-locked", &args)
        }
        LayerTreeActionError::ReorderOutOfBounds {
            layer_id,
            direction: _,
        } => {
            let mut args = FluentArgs::new();
            args.set("id", layer_id.clone());
            catalog.lookup_args("layers-err-reorder-bounds", &args)
        }
        LayerTreeActionError::Protocol { reason } => {
            let mut args = FluentArgs::new();
            args.set("reason", reason.clone());
            catalog.lookup_args("layers-err-protocol", &args)
        }
    }
}

/// Pure UI state tracking collapsed Page/Track container nodes in the Layers sidebar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayersPanelState {
    collapsed_containers: BTreeSet<String>,
}

impl LayersPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `container_id` (Page or Track ID) is currently collapsed.
    pub fn is_collapsed(&self, container_id: &str) -> bool {
        self.collapsed_containers.contains(container_id)
    }

    /// Toggles collapse state for `container_id`, returning the new `is_collapsed` value.
    pub fn toggle_collapsed(&mut self, container_id: &str) -> bool {
        if self.collapsed_containers.contains(container_id) {
            self.collapsed_containers.remove(container_id);
            false
        } else {
            self.collapsed_containers.insert(container_id.to_string());
            true
        }
    }

    /// Explicitly sets collapse state for `container_id`.
    pub fn set_collapsed(&mut self, container_id: &str, collapsed: bool) {
        if collapsed {
            self.collapsed_containers.insert(container_id.to_string());
        } else {
            self.collapsed_containers.remove(container_id);
        }
    }

    /// Prunes stale collapsed container IDs that no longer exist in the active Composition.
    pub fn reconcile_with_project(
        &mut self,
        project: &Project,
        active_composition_id: Option<&str>,
    ) {
        let Some(comp_id) = active_composition_id else {
            self.collapsed_containers.clear();
            return;
        };
        let Some(comp) = project.compositions.get(comp_id) else {
            self.collapsed_containers.clear();
            return;
        };

        let valid_ids: BTreeSet<&str> = match &comp.body {
            CompositionKind::Static { pages } => pages.iter().map(|p| p.id.as_str()).collect(),
            CompositionKind::Timed { timeline } => {
                timeline.tracks.iter().map(|t| t.id.as_str()).collect()
            }
        };
        self.collapsed_containers
            .retain(|id| valid_ids.contains(id.as_str()));
    }

    /// Clears all transient collapse state (e.g. when switching Projects).
    pub fn reset(&mut self) {
        self.collapsed_containers.clear();
    }
}

/// Projects the active [`Composition`]'s hierarchical Layer (or timed Track/Clip) tree in
/// front-to-back visual stacking order.
pub fn build_active_composition_layer_tree(
    project: &Project,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
    selected_page_id: Option<&str>,
    selected_layer_id: Option<&str>,
    panel_state: &LayersPanelState,
) -> Option<ActiveCompositionLayerTree> {
    let comp = resolve_active_composition(project, selected_deliverable_id, selected_composition_id)?;

    match &comp.body {
        CompositionKind::Static { pages } => {
            let active_page_id = selected_page_id
                .filter(|pid| pages.iter().any(|p| p.id == *pid))
                .or_else(|| pages.first().map(|p| p.id.as_str()));

            let mut total_layer_count: usize = 0;
            let mut page_groups = Vec::with_capacity(pages.len());

            for page in pages {
                let is_active_page = active_page_id == Some(page.id.as_str());
                let is_collapsed = panel_state.is_collapsed(&page.id);
                let layer_len = page.layers.len();
                total_layer_count = total_layer_count.saturating_add(layer_len);

                let mut entries = Vec::with_capacity(layer_len);
                for (stacking_rank, (doc_index, layer)) in
                    page.layers.iter().enumerate().rev().enumerate()
                {
                    let kind = match &layer.content {
                        LayerKind::Image { media_id: _ } => LayerNodeKind::Image,
                        LayerKind::Text {
                            text: _,
                            language: _,
                            style: _,
                        } => LayerNodeKind::Text,
                        LayerKind::Shape(_) => LayerNodeKind::Shape,
                    };
                    let can_move_up = !layer.locked && doc_index.saturating_add(1) < layer_len;
                    let can_move_down = !layer.locked && doc_index > 0;

                    entries.push(LayerTreeEntry {
                        composition_id: comp.id.clone(),
                        page_id: page.id.clone(),
                        layer_id: layer.id.clone(),
                        name: layer.name.clone(),
                        kind,
                        visible: layer.visible,
                        locked: layer.locked,
                        is_selected: is_active_page && selected_layer_id == Some(layer.id.as_str()),
                        doc_index,
                        stacking_rank,
                        depth: 1,
                        can_move_up,
                        can_move_down,
                    });
                }

                page_groups.push(LayerPageGroup {
                    composition_id: comp.id.clone(),
                    page_id: page.id.clone(),
                    name: page.name.clone(),
                    is_active_page,
                    is_collapsed,
                    total_layer_count: layer_len,
                    layers: entries,
                });
            }

            Some(ActiveCompositionLayerTree {
                composition_id: comp.id.clone(),
                composition_name: comp.name.clone(),
                total_layer_count,
                hierarchy: CompositionLayerHierarchy::Static { pages: page_groups },
            })
        }
        CompositionKind::Timed { timeline } => {
            let mut total_layer_count: usize = 0;
            let mut track_groups = Vec::with_capacity(timeline.tracks.len());

            for track in &timeline.tracks {
                let is_collapsed = panel_state.is_collapsed(&track.id);
                total_layer_count = total_layer_count.saturating_add(track.clips.len());

                let clips = track
                    .clips
                    .iter()
                    .map(|clip| TimedClipNode {
                        track_id: track.id.clone(),
                        clip_id: clip.id.clone(),
                        name: clip.name.clone(),
                        is_selected: selected_layer_id == Some(clip.id.as_str()),
                        depth: 1,
                    })
                    .collect();

                track_groups.push(TimedTrackGroup {
                    track_id: track.id.clone(),
                    name: track.name.clone(),
                    kind: track.kind,
                    visible: track.visible,
                    is_collapsed,
                    clips,
                });
            }

            Some(ActiveCompositionLayerTree {
                composition_id: comp.id.clone(),
                composition_name: comp.name.clone(),
                total_layer_count,
                hierarchy: CompositionLayerHierarchy::Timed {
                    tracks: track_groups,
                },
            })
        }
    }
}

/// Builds an atomic, undoable [`Transaction`] toggling a [`Layer`]'s visibility flag.
pub fn build_toggle_layer_visibility_transaction(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let (_, _, layer) = find_static_layer(project, composition_id, page_id, layer_id)?;
    Transaction::single(
        tx_label,
        Command::SetLayerVisibility {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            visible: !layer.visible,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Builds an atomic, undoable [`Transaction`] toggling a [`Layer`]'s lock state.
pub fn build_toggle_layer_lock_transaction(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let (_, _, layer) = find_static_layer(project, composition_id, page_id, layer_id)?;
    Transaction::single(
        tx_label,
        Command::SetLayerLock {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            locked: !layer.locked,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Builds an atomic, undoable [`Transaction`] moving an unlocked [`Layer`] one step up (forward)
/// or down (backward) in stacking order.
pub fn build_reorder_layer_transaction(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    direction: LayerReorderDirection,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let (page, from_index, layer) = find_static_layer(project, composition_id, page_id, layer_id)?;
    if layer.locked {
        return Err(LayerTreeActionError::LayerLocked {
            layer_id: layer_id.to_string(),
        });
    }

    let to_index = match direction {
        LayerReorderDirection::Up => {
            let next = from_index.saturating_add(1);
            if next >= page.layers.len() {
                return Err(LayerTreeActionError::ReorderOutOfBounds {
                    layer_id: layer_id.to_string(),
                    direction,
                });
            }
            next
        }
        LayerReorderDirection::Down => {
            let Some(prev) = from_index.checked_sub(1) else {
                return Err(LayerTreeActionError::ReorderOutOfBounds {
                    layer_id: layer_id.to_string(),
                    direction,
                });
            };
            prev
        }
    };

    Transaction::single(
        tx_label,
        Command::ReorderLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            to_index,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Builds an atomic, undoable [`Transaction`] moving an unlocked [`Layer`] directly to `to_index`
/// in the Page's back-to-front stacking order.
pub fn build_reorder_layer_to_index_transaction(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
    to_index: usize,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let (page, from_index, layer) = find_static_layer(project, composition_id, page_id, layer_id)?;
    if layer.locked {
        return Err(LayerTreeActionError::LayerLocked {
            layer_id: layer_id.to_string(),
        });
    }

    if to_index >= page.layers.len() || to_index == from_index {
        let direction = if to_index >= from_index {
            LayerReorderDirection::Up
        } else {
            LayerReorderDirection::Down
        };
        return Err(LayerTreeActionError::ReorderOutOfBounds {
            layer_id: layer_id.to_string(),
            direction,
        });
    }

    Transaction::single(
        tx_label,
        Command::ReorderLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
            to_index,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

fn build_quick_shape_for_canvas(
    preset: QuickShapePreset,
    canvas_width: u32,
    canvas_height: u32,
) -> (ShapeLayer, Transform2D) {
    let pw = (canvas_width as f32).max(1.0);
    let ph = (canvas_height as f32).max(1.0);

    let max_rect_w = pw.min(360.0);
    let rect_w = (pw * 0.42)
        .clamp(32.0_f32.min(max_rect_w), max_rect_w)
        .max(1.0)
        .round()
        .min(pw);
    let max_rect_h = ph.min(240.0);
    let rect_h = (ph * 0.30)
        .clamp(24.0_f32.min(max_rect_h), max_rect_h)
        .max(1.0)
        .round()
        .min(ph);

    let min_dim = pw.min(ph);
    let max_circle_d = min_dim.min(200.0);
    let circle_d = (min_dim * 0.30)
        .clamp(24.0_f32.min(max_circle_d), max_circle_d)
        .max(1.0)
        .round()
        .min(min_dim);

    let max_line_len = pw.min(420.0);
    let line_len = (pw * 0.48)
        .clamp(32.0_f32.min(max_line_len), max_line_len)
        .max(1.0)
        .round()
        .min(pw);

    let max_corner = 0.5 * rect_w.min(rect_h);
    let corner_radius = (rect_w.min(rect_h) * 0.18)
        .min(24.0)
        .floor()
        .clamp(0.0, max_corner);

    let shape = match preset {
        QuickShapePreset::Rect => ShapeLayer {
            geometry: ShapeGeometry::Rect {
                width: rect_w,
                height: rect_h,
                corner_radius: 0.0,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(231, 164, 59, 255)),
            stroke: None,
        },
        QuickShapePreset::RoundedRect => ShapeLayer {
            geometry: ShapeGeometry::Rect {
                width: rect_w,
                height: rect_h,
                corner_radius,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(59, 130, 246, 255)),
            stroke: Some(ShapeStroke {
                color: ColorRgba::from_u8(245, 245, 250, 255),
                width: 2.0,
            }),
        },
        QuickShapePreset::Ellipse => ShapeLayer {
            geometry: ShapeGeometry::Ellipse {
                width: circle_d,
                height: circle_d,
            },
            fill: ShapeFill::Solid(ColorRgba::from_u8(140, 184, 197, 255)),
            stroke: None,
        },
        QuickShapePreset::Line => ShapeLayer {
            geometry: ShapeGeometry::Line {
                x2: line_len,
                y2: 0.0,
            },
            fill: ShapeFill::None,
            stroke: Some(ShapeStroke {
                color: ColorRgba::from_u8(250, 220, 90, 255),
                width: 4.0,
            }),
        },
    };

    let transform = Transform2D {
        x: (pw * 0.5).round(),
        y: (ph * 0.5).round(),
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    };

    (shape, transform)
}

/// Builds an atomic, undoable [`Transaction`] inserting a centered quick-preset Shape [`Layer`]
/// onto a static [`Page`].
pub fn build_insert_shape_layer_transaction(
    project: &Project,
    composition_id: &str,
    page_id: &str,
    preset: QuickShapePreset,
    layer_name: String,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let comp = project.compositions.get(composition_id).ok_or_else(|| {
        LayerTreeActionError::CompositionNotFound {
            id: composition_id.to_string(),
        }
    })?;
    let pages = match &comp.body {
        CompositionKind::Static { pages } => pages,
        CompositionKind::Timed { timeline: _ } => {
            return Err(LayerTreeActionError::CompositionNotStatic {
                id: composition_id.to_string(),
            });
        }
    };
    let page = pages
        .iter()
        .find(|p| p.id == page_id)
        .ok_or_else(|| LayerTreeActionError::PageNotFound {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
        })?;

    let prefix = preset.id_prefix();
    let mut seq: usize = 1;
    let layer_id = loop {
        let candidate = format!("{prefix}-{seq}");
        if !page.layers.iter().any(|l| l.id == candidate) {
            break candidate;
        }
        seq = seq.saturating_add(1);
    };

    let (shape, transform) = build_quick_shape_for_canvas(preset, page.width, page.height);

    Transaction::single(
        tx_label,
        Command::AddShapeLayer {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id,
            name: layer_name,
            visible: true,
            locked: false,
            opacity: 1.0,
            transform,
            shape,
            index: None,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Builds an atomic, undoable [`Transaction`] inserting a centered quick-preset [`TimedShapeLayer`]
/// onto a timed [`Composition`] at `playhead`.
pub fn build_insert_timed_shape_transaction(
    project: &Project,
    composition_id: &str,
    preset: QuickShapePreset,
    playhead: Ticks,
    layer_name: String,
    tx_label: String,
) -> Result<Transaction, LayerTreeActionError> {
    let comp = project.compositions.get(composition_id).ok_or_else(|| {
        LayerTreeActionError::CompositionNotFound {
            id: composition_id.to_string(),
        }
    })?;
    let timeline = match &comp.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { pages: _ } => {
            return Err(LayerTreeActionError::Protocol {
                reason: format!("composition `{composition_id}` is not a timed composition"),
            });
        }
    };
    if timeline.duration <= Ticks::ZERO {
        return Err(LayerTreeActionError::Protocol {
            reason: "timed composition duration must be strictly positive".to_string(),
        });
    }

    let existing = project.timed_shapes(composition_id);
    let prefix = preset.id_prefix();
    let mut seq: usize = 1;
    let shape_id = loop {
        let candidate = format!("timed-{prefix}-{seq}");
        if !existing.iter().any(|s| s.id == candidate) {
            break candidate;
        }
        seq = seq.saturating_add(1);
    };

    let default_span = Ticks::new(3 * TICKS_PER_SECOND);
    let clamped_playhead = playhead.max(Ticks::ZERO);
    let (timeline_in, duration) = if clamped_playhead < timeline.duration {
        let remaining = timeline
            .duration
            .checked_sub(clamped_playhead)
            .unwrap_or(timeline.duration);
        (clamped_playhead, remaining.min(default_span))
    } else {
        (Ticks::ZERO, timeline.duration.min(default_span))
    };

    let (shape, transform) = build_quick_shape_for_canvas(preset, timeline.width, timeline.height);
    let shape_layer = TimedShapeLayer {
        id: shape_id,
        name: layer_name,
        timeline_in,
        duration,
        visible: true,
        locked: false,
        opacity: 1.0,
        transform,
        shape,
        fill_variable: None,
        stroke_variable: None,
    };

    Transaction::single(
        tx_label,
        Command::AddTimedShape {
            composition_id: composition_id.to_string(),
            shape_layer,
            index: None,
        },
    )
    .map_err(|err| LayerTreeActionError::Protocol {
        reason: err.to_string(),
    })
}

/// Deterministic element key for a Page group container (`layer-page-group-{page}`).
pub fn layer_page_group_key(page_id: &str) -> String {
    format!("layer-page-group-{}", sanitize_segment(page_id))
}

/// Deterministic element key for a Page collapse/expand toggle (`btn-layer-page-toggle-{page}`).
pub fn layer_page_toggle_key(page_id: &str) -> String {
    format!("btn-layer-page-toggle-{}", sanitize_segment(page_id))
}

/// Deterministic element key for a Page header row (`layer-page-header-{page}`).
pub fn layer_page_header_key(page_id: &str) -> String {
    format!("layer-page-header-{}", sanitize_segment(page_id))
}

/// Deterministic element key for a Layer tree row (`layer-item-{page}-{layer}`).
pub fn layer_item_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "layer-item-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

/// Deterministic element key for a Layer name text node (`layer-name-{page}-{layer}`).
pub fn layer_name_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "layer-name-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

/// Deterministic element key for a Layer Move Up button (`btn-layer-move-up-{page}-{layer}`).
pub fn layer_move_up_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "btn-layer-move-up-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

/// Deterministic element key for a Layer Move Down button (`btn-layer-move-down-{page}-{layer}`).
pub fn layer_move_down_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "btn-layer-move-down-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

/// Deterministic element key for a Layer visibility (eye) button (`btn-layer-visibility-{page}-{layer}`).
pub fn layer_visibility_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "btn-layer-visibility-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

/// Deterministic element key for a Layer lock toggle button (`btn-layer-lock-{page}-{layer}`).
pub fn layer_lock_key(page_id: &str, layer_id: &str) -> String {
    format!(
        "btn-layer-lock-{}-{}",
        sanitize_segment(page_id),
        sanitize_segment(layer_id)
    )
}

pub(crate) fn layer_track_group_key(track_id: &str) -> String {
    format!("layer-track-group-{}", sanitize_segment(track_id))
}

pub(crate) fn layer_track_toggle_key(track_id: &str) -> String {
    format!("btn-layer-track-toggle-{}", sanitize_segment(track_id))
}

pub(crate) fn layer_clip_item_key(track_id: &str, clip_id: &str) -> String {
    format!(
        "layer-clip-item-{}-{}",
        sanitize_segment(track_id),
        sanitize_segment(clip_id)
    )
}

fn resolve_active_composition<'a>(
    project: &'a Project,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
) -> Option<&'a Composition> {
    let comp_id = crate::brand_presets::resolve_active_composition_id(
        project,
        selected_deliverable_id,
        selected_composition_id,
    )?;
    project.compositions.get(&comp_id)
}

fn find_static_layer<'a>(
    project: &'a Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
) -> Result<(&'a Page, usize, &'a Layer), LayerTreeActionError> {
    let comp = project.compositions.get(composition_id).ok_or_else(|| {
        LayerTreeActionError::CompositionNotFound {
            id: composition_id.to_string(),
        }
    })?;

    let pages = match &comp.body {
        CompositionKind::Static { pages } => pages,
        CompositionKind::Timed { timeline: _ } => {
            return Err(LayerTreeActionError::CompositionNotStatic {
                id: composition_id.to_string(),
            });
        }
    };

    let page = pages
        .iter()
        .find(|p| p.id == page_id)
        .ok_or_else(|| LayerTreeActionError::PageNotFound {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
        })?;

    let (idx, layer) = page
        .layers
        .iter()
        .enumerate()
        .find(|(_, l)| l.id == layer_id)
        .ok_or_else(|| LayerTreeActionError::LayerNotFound {
            composition_id: composition_id.to_string(),
            page_id: page_id.to_string(),
            layer_id: layer_id.to_string(),
        })?;

    Ok((page, idx, layer))
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dot = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '_' | '-') {
            out.push(lower);
            prev_dot = false;
        } else if lower == '.' {
            if !prev_dot {
                out.push('.');
                prev_dot = true;
            }
        } else {
            out.push('-');
            prev_dot = false;
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "node".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{ColorRgba, Transform2D};

    #[test]
    fn sanitize_segment_handles_empty_dots_and_punctuation() {
        assert_eq!(sanitize_segment("Page:1"), "page-1");
        assert_eq!(sanitize_segment("Layer_Top"), "layer_top");
        assert_eq!(sanitize_segment("..."), "node");
        assert_eq!(sanitize_segment(""), "node");
    }

    #[test]
    fn panel_state_toggle_and_reconcile_clears_when_composition_missing() {
        let project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
        let mut state = LayersPanelState::new();
        assert!(state.toggle_collapsed("page-1"));
        assert!(state.is_collapsed("page-1"));
        assert!(!state.toggle_collapsed("page-1"));
        assert!(!state.is_collapsed("page-1"));

        state.set_collapsed("page-1", true);
        state.reconcile_with_project(&project, None);
        assert!(!state.is_collapsed("page-1"));
    }

    #[test]
    fn single_layer_page_cannot_move_up_or_down() {
        let mut project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
        project.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Single".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 100,
                        height: 100,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![Layer {
                            id: "only".to_string(),
                            name: "Only".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Image {
                                media_id: "m1".to_string(),
                            },
                        }],
                    }],
                },
            },
        );
        let state = LayersPanelState::new();
        let tree =
            build_active_composition_layer_tree(&project, None, Some("comp-1"), None, None, &state)
                .expect("tree");
        let CompositionLayerHierarchy::Static { pages } = tree.hierarchy else {
            panic!("expected static");
        };
        assert!(!pages[0].layers[0].can_move_up);
        assert!(!pages[0].layers[0].can_move_down);
    }

    #[test]
    fn quick_insert_shape_handles_small_pages_without_panicking_and_supports_timed_compositions() {
        use zonda_doc::Timeline;
        use zonda_time::FrameRate;

        for (w, h) in [(1u32, 1u32), (16, 16), (20, 12)] {
            let mut project = Project::new("Small", "2026-12-20T18:00:00Z").expect("new project");
            project.compositions.insert(
                "comp-small".to_string(),
                Composition {
                    id: "comp-small".to_string(),
                    name: "Small".to_string(),
                    body: CompositionKind::Static {
                        pages: vec![Page {
                            id: "page-1".to_string(),
                            name: "Tiny".to_string(),
                            width: w,
                            height: h,
                            background: ColorRgba::from_u8(0, 0, 0, 255),
                            layers: Vec::new(),
                        }],
                    },
                },
            );
            for preset in [
                QuickShapePreset::Rect,
                QuickShapePreset::RoundedRect,
                QuickShapePreset::Ellipse,
                QuickShapePreset::Line,
            ] {
                let tx = build_insert_shape_layer_transaction(
                    &project,
                    "comp-small",
                    "page-1",
                    preset,
                    format!("{preset:?}"),
                    "Insert".to_string(),
                )
                .unwrap_or_else(|e| panic!("failed for {w}x{h} {preset:?}: {e}"));
                assert_eq!(tx.commands.len(), 1);
            }
        }

        let mut timed_project =
            Project::new("Timed", "2026-12-20T18:00:00Z").expect("timed project");
        timed_project.compositions.insert(
            "comp-timed".to_string(),
            Composition {
                id: "comp-timed".to_string(),
                name: "Timed".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 640,
                        height: 360,
                        frame_rate: FrameRate::new(30, 1).expect("fps"),
                        duration: Ticks::new(5 * TICKS_PER_SECOND),
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        tracks: Vec::new(),
                    },
                },
            },
        );
        let timed_tx = build_insert_timed_shape_transaction(
            &timed_project,
            "comp-timed",
            QuickShapePreset::RoundedRect,
            Ticks::new(TICKS_PER_SECOND),
            "Card".to_string(),
            "Insert timed shape".to_string(),
        )
        .expect("timed shape insert tx");
        assert!(matches!(
            timed_tx.commands.as_slice(),
            [Command::AddTimedShape {
                composition_id,
                shape_layer,
                ..
            }] if composition_id == "comp-timed"
                && shape_layer.timeline_in == Ticks::new(TICKS_PER_SECOND)
                && shape_layer.duration == Ticks::new(3 * TICKS_PER_SECOND)
        ));
    }
}
