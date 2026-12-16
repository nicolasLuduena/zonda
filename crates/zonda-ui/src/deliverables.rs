use thiserror::Error;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project, Timeline,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Ticks};

use crate::i18n::{FluentArgs, I18nCatalog};

/// Default canvas width (in pixels) for a newly created static Deliverable & Composition.
pub const DEFAULT_STATIC_WIDTH: u32 = 1080;
/// Default canvas height (in pixels) for a newly created static Deliverable & Composition.
pub const DEFAULT_STATIC_HEIGHT: u32 = 1080;
/// Default canvas width (in pixels) for a newly created timed Deliverable & Composition.
pub const DEFAULT_TIMED_WIDTH: u32 = 1920;
/// Default canvas height (in pixels) for a newly created timed Deliverable & Composition.
pub const DEFAULT_TIMED_HEIGHT: u32 = 1080;
/// Default duration (in whole seconds, converted to exact `zonda-time` ticks) for a newly created timed Composition.
pub const DEFAULT_TIMED_DURATION_SECS: i64 = 10;

const MAX_SEQUENTIAL_ID_ATTEMPTS: u32 = 100_000;

/// Backing [`Composition`] kind surfaced by each Left Sidebar Deliverable entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeliverableCompositionKind {
    Static,
    Timed,
}

impl DeliverableCompositionKind {
    /// Returns the Fluent `.ftl` key for this kind's localized badge (`Static` / `Timed`).
    pub const fn badge_key(self) -> &'static str {
        match self {
            Self::Static => "deliverable-kind-static",
            Self::Timed => "deliverable-kind-timed",
        }
    }

    /// Returns the default [`ExportFormat`] assigned when creating a Deliverable of this kind.
    pub const fn default_export_format(self) -> ExportFormat {
        match self {
            Self::Static => ExportFormat::Png,
            Self::Timed => ExportFormat::Mp4,
        }
    }

    /// Returns default `(width, height)` canvas dimensions for newly created Deliverables of this kind.
    pub const fn default_dimensions(self) -> (u32, u32) {
        match self {
            Self::Static => (DEFAULT_STATIC_WIDTH, DEFAULT_STATIC_HEIGHT),
            Self::Timed => (DEFAULT_TIMED_WIDTH, DEFAULT_TIMED_HEIGHT),
        }
    }

    /// Returns the Fluent `.ftl` key for the default display name template (`$index`).
    pub const fn default_name_key(self) -> &'static str {
        match self {
            Self::Static => "deliverables-default-static-name",
            Self::Timed => "deliverables-default-timed-name",
        }
    }

    /// Returns the Fluent `.ftl` key for the Transaction label when creating a Deliverable of this kind.
    pub const fn create_tx_label_key(self) -> &'static str {
        match self {
            Self::Static => "deliverables-tx-create-static",
            Self::Timed => "deliverables-tx-create-timed",
        }
    }
}

/// Read-only view model for a single Project [`Deliverable`] rendered in the Left Sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliverableListItem {
    pub id: String,
    pub name: String,
    pub kind: DeliverableCompositionKind,
    pub is_active: bool,
}

/// Structured validation errors returned when constructing Deliverable Transactions.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum DeliverableActionError {
    #[error("deliverable name cannot be empty, whitespace, or contain NUL bytes")]
    InvalidName,

    #[error("deliverable `{id}` not found in project")]
    DeliverableNotFound { id: String },

    #[error("deliverable `{id}` name is unchanged")]
    UnchangedName { id: String },

    #[error("failed to construct valid protocol transaction: {reason}")]
    Protocol { reason: String },
}

/// Maps a [`DeliverableActionError`] into a localized Fluent string for UI error banners.
pub fn localize_deliverable_action_error(
    catalog: &I18nCatalog,
    err: &DeliverableActionError,
) -> String {
    match err {
        DeliverableActionError::InvalidName => catalog.lookup("deliverables-err-invalid-name"),
        DeliverableActionError::DeliverableNotFound { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("deliverables-err-not-found", &args)
        }
        DeliverableActionError::UnchangedName { id } => {
            let mut args = FluentArgs::new();
            args.set("id", id.clone());
            catalog.lookup_args("deliverables-err-unchanged-name", &args)
        }
        DeliverableActionError::Protocol { reason } => {
            let mut args = FluentArgs::new();
            args.set("reason", reason.clone());
            catalog.lookup_args("deliverables-err-protocol", &args)
        }
    }
}

/// Output of [`build_create_deliverable_transaction`], bundling generated IDs and the atomic [`Transaction`].
#[derive(Clone, Debug, PartialEq)]
pub struct CreatedDeliverableTx {
    pub deliverable_id: String,
    pub composition_id: String,
    pub transaction: Transaction,
}

/// Transient UI state for the Left Sidebar Deliverables section (kept pure and Rune-free).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliverablesPanelState {
    renaming_deliverable_id: Option<String>,
    pending_select_deliverable_id: Option<String>,
}

impl DeliverablesPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the deliverable ID currently open in inline rename mode, if any.
    pub fn renaming_id(&self) -> Option<&str> {
        self.renaming_deliverable_id.as_deref()
    }

    /// Opens inline rename mode for `deliverable_id`.
    pub fn begin_rename(&mut self, deliverable_id: String) {
        self.renaming_deliverable_id = Some(deliverable_id);
    }

    /// Exits inline rename mode without mutating the document.
    pub fn cancel_rename(&mut self) {
        self.renaming_deliverable_id = None;
    }

    /// Records a newly created deliverable ID to auto-select once its WebSocket diff arrives.
    pub fn set_pending_select(&mut self, deliverable_id: String) {
        self.pending_select_deliverable_id = Some(deliverable_id);
    }

    /// Clears any pending auto-selection (for example when a transaction dispatch fails).
    pub fn clear_pending_select(&mut self) {
        self.pending_select_deliverable_id = None;
    }

    /// Reconciles transient panel state against an updated [`Project`] mirror, returning the
    /// resolved active deliverable ID to store in `WorkspaceSelection`.
    pub fn reconcile_with_project(
        &mut self,
        project: &Project,
        current_selected: Option<&str>,
    ) -> Option<String> {
        self.reconcile_with_project_and_composition(project, current_selected, None)
            .0
    }

    /// Reconciles transient panel state against `project`, honoring an initial
    /// `preferred_composition` (e.g. from `--composition`) when no Deliverable is selected yet.
    ///
    /// Returns `(resolved_deliverable_id, should_clear_canvas_selection)`. Canvas selection
    /// (`selected_composition_id`, `selected_page_id`, `selected_timeline_clip`) is only cleared
    /// when switching away from an existing Deliverable or when the resolved Deliverable points
    /// to a different Composition than `preferred_composition`.
    pub fn reconcile_with_project_and_composition(
        &mut self,
        project: &Project,
        current_selected: Option<&str>,
        preferred_composition: Option<&str>,
    ) -> (Option<String>, bool) {
        if let Some(renaming) = self.renaming_deliverable_id.as_deref()
            && !project.deliverables.contains_key(renaming)
        {
            self.renaming_deliverable_id = None;
        }

        let next_selected = if let Some(pending) = self.pending_select_deliverable_id.as_deref()
            && project.deliverables.contains_key(pending)
        {
            self.pending_select_deliverable_id.take()
        } else {
            resolve_deliverable_id_for_composition(project, current_selected, preferred_composition)
        };

        if next_selected.as_deref() == current_selected {
            return (next_selected, false);
        }

        let resolved_comp_id = next_selected
            .as_deref()
            .and_then(|id| project.deliverables.get(id))
            .map(|d| d.composition_id.as_str());

        let should_clear_canvas_selection = current_selected.is_some()
            || (preferred_composition.is_some()
                && resolved_comp_id.is_some()
                && resolved_comp_id != preferred_composition);

        (next_selected, should_clear_canvas_selection)
    }

    /// Resets transient editing state when switching Projects or closing the active mirror.
    pub fn reset(&mut self) {
        self.renaming_deliverable_id = None;
        self.pending_select_deliverable_id = None;
    }
}

/// Resolves the effective active [`Deliverable`] ID for `project`.
///
/// Honors `preferred` when it exists in `project.deliverables`, otherwise falls back to the
/// first Deliverable in deterministic `BTreeMap` key order (or `None` if the Project has none).
pub fn resolve_active_deliverable_id(project: &Project, preferred: Option<&str>) -> Option<String> {
    if let Some(id) = preferred
        && project.deliverables.contains_key(id)
    {
        return Some(id.to_string());
    }
    project.deliverables.keys().next().cloned()
}

/// Resolves the active [`Deliverable`] ID while inferring the first Deliverable referencing
/// `preferred_composition` when `preferred_deliverable` is absent.
pub fn resolve_deliverable_id_for_composition(
    project: &Project,
    preferred_deliverable: Option<&str>,
    preferred_composition: Option<&str>,
) -> Option<String> {
    if let Some(id) = preferred_deliverable
        && project.deliverables.contains_key(id)
    {
        return Some(id.to_string());
    }
    if preferred_deliverable.is_none()
        && let Some(comp_id) = preferred_composition
        && let Some((deliv_id, _)) = project
            .deliverables
            .iter()
            .find(|(_, deliv)| deliv.composition_id == comp_id)
    {
        return Some(deliv_id.clone());
    }
    project.deliverables.keys().next().cloned()
}

fn deliverable_composition_kind(project: &Project, composition_id: &str) -> DeliverableCompositionKind {
    project
        .compositions
        .get(composition_id)
        .map(|comp| match &comp.body {
            CompositionKind::Static { pages: _ } => DeliverableCompositionKind::Static,
            CompositionKind::Timed { timeline: _ } => DeliverableCompositionKind::Timed,
        })
        .unwrap_or(DeliverableCompositionKind::Static)
}

/// Resolves only the active [`DeliverableListItem`] in `O(log N)` without allocating a full list.
pub fn resolve_active_deliverable_item(
    project: &Project,
    active_deliverable_id: Option<&str>,
) -> Option<DeliverableListItem> {
    let resolved_id = resolve_active_deliverable_id(project, active_deliverable_id)?;
    let deliv = project.deliverables.get(&resolved_id)?;
    Some(DeliverableListItem {
        id: resolved_id,
        name: deliv.name.clone(),
        kind: deliverable_composition_kind(project, &deliv.composition_id),
        is_active: true,
    })
}

/// Projects all [`Deliverable`]s in `project` into deterministic [`DeliverableListItem`]s with
/// static vs. timed [`DeliverableCompositionKind`] indicators and active selection flags.
pub fn list_project_deliverables(
    project: &Project,
    active_deliverable_id: Option<&str>,
) -> Vec<DeliverableListItem> {
    let resolved_active = resolve_active_deliverable_id(project, active_deliverable_id);
    let mut items = Vec::with_capacity(project.deliverables.len());

    for (deliv_id, deliv) in &project.deliverables {
        let kind = deliverable_composition_kind(project, &deliv.composition_id);

        items.push(DeliverableListItem {
            id: deliv_id.clone(),
            name: deliv.name.clone(),
            kind,
            is_active: resolved_active.as_deref() == Some(deliv_id.as_str()),
        });
    }

    items
}

/// Builds a single atomic, undoable [`Transaction`] creating both a fresh static or timed
/// [`Composition`] and a backing [`Deliverable`] referencing it.
///
/// Works even on a brand-new Project with zero existing Compositions, generating collision-free
/// sequential IDs (`deliv-1`/`comp-1`, `deliv-2`/`comp-2`, ...).
pub fn build_create_deliverable_transaction(
    project: &Project,
    kind: DeliverableCompositionKind,
    name: &str,
    default_page_name: &str,
    tx_label: String,
) -> Result<CreatedDeliverableTx, DeliverableActionError> {
    let clean_name = sanitize_deliverable_name(name)?;
    let page_name = sanitize_page_name(default_page_name);

    let deliverable_id = next_available_id("deliv", |candidate| {
        project.deliverables.contains_key(candidate)
    })?;
    let composition_id = next_available_id("comp", |candidate| {
        project.compositions.contains_key(candidate)
    })?;

    let (width, height) = kind.default_dimensions();
    let composition = match kind {
        DeliverableCompositionKind::Static => Composition {
            id: composition_id.clone(),
            name: clean_name.clone(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: page_name,
                    width,
                    height,
                    background: ColorRgba::from_u8(20, 24, 30, 255),
                    layers: Vec::new(),
                }],
            },
        },
        DeliverableCompositionKind::Timed => {
            let duration = Ticks::from_seconds(DEFAULT_TIMED_DURATION_SECS).map_err(|err| {
                DeliverableActionError::Protocol {
                    reason: err.to_string(),
                }
            })?;
            Composition {
                id: composition_id.clone(),
                name: clean_name.clone(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width,
                        height,
                        background: ColorRgba::from_u8(16, 18, 22, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration,
                        tracks: Vec::new(),
                    },
                },
            }
        }
    };

    let deliverable = Deliverable {
        id: deliverable_id.clone(),
        name: clean_name,
        composition_id: composition_id.clone(),
        format: kind.default_export_format(),
        width,
        height,
        copy_docs: Vec::new(),
    };

    let transaction = Transaction::new(
        tx_label,
        vec![
            Command::CreateComposition { composition },
            Command::CreateDeliverable { deliverable },
        ],
    )
    .map_err(|err| DeliverableActionError::Protocol {
        reason: err.to_string(),
    })?;

    Ok(CreatedDeliverableTx {
        deliverable_id,
        composition_id,
        transaction,
    })
}

/// Builds an atomic, undoable [`Transaction`] renaming an existing [`Deliverable`].
pub fn build_rename_deliverable_transaction(
    project: &Project,
    deliverable_id: &str,
    new_name: &str,
    tx_label: String,
) -> Result<Transaction, DeliverableActionError> {
    let clean_name = sanitize_deliverable_name(new_name)?;
    let existing = project.deliverables.get(deliverable_id).ok_or_else(|| {
        DeliverableActionError::DeliverableNotFound {
            id: deliverable_id.to_string(),
        }
    })?;

    if existing.name == clean_name {
        return Err(DeliverableActionError::UnchangedName {
            id: deliverable_id.to_string(),
        });
    }

    Transaction::single(
        tx_label,
        Command::RenameDeliverable {
            deliverable_id: deliverable_id.to_string(),
            name: clean_name,
        },
    )
    .map_err(|err| DeliverableActionError::Protocol {
        reason: err.to_string(),
    })
}

fn sanitize_deliverable_name(raw: &str) -> Result<String, DeliverableActionError> {
    if raw.contains('\0') {
        return Err(DeliverableActionError::InvalidName);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DeliverableActionError::InvalidName);
    }
    Ok(trimmed.to_string())
}

fn sanitize_page_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        "Page 1".to_string()
    } else {
        trimmed.to_string()
    }
}

fn next_available_id(
    prefix: &str,
    exists: impl Fn(&str) -> bool,
) -> Result<String, DeliverableActionError> {
    for n in 1..=MAX_SEQUENTIAL_ID_ATTEMPTS {
        let candidate = format!("{prefix}-{n}");
        if !exists(&candidate) {
            return Ok(candidate);
        }
    }
    Err(DeliverableActionError::Protocol {
        reason: format!("exhausted sequential `{prefix}` identifiers"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_state_cancels_rename_when_target_disappears_after_undo() {
        let project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
        let mut panel = DeliverablesPanelState::new();
        panel.begin_rename("deliv-1".to_string());
        panel.set_pending_select("deliv-2".to_string());

        let active = panel.reconcile_with_project(&project, Some("deliv-1"));
        assert_eq!(active, None);
        assert_eq!(panel.renaming_id(), None);
    }

    #[test]
    fn sequential_ids_skip_gaps_and_existing_entries() {
        let mut project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
        project.compositions.insert(
            "comp-1".to_string(),
            Composition {
                id: "comp-1".to_string(),
                name: "Existing".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-1".to_string(),
            Deliverable {
                id: "deliv-1".to_string(),
                name: "Existing".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        );
        project.deliverables.insert(
            "deliv-2".to_string(),
            Deliverable {
                id: "deliv-2".to_string(),
                name: "Second".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        );

        let created = build_create_deliverable_transaction(
            &project,
            DeliverableCompositionKind::Timed,
            "Cut 3",
            "Page 1",
            "Create timed".to_string(),
        )
        .expect("build tx");
        assert_eq!(created.deliverable_id, "deliv-3");
        assert_eq!(created.composition_id, "comp-2");
    }
}
