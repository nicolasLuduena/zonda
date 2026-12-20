use zonda_proto::{TurnDiffSummary, TurnSnapshotLink};

use crate::canvas_transform::CanvasViewportTransform;
use crate::chat::ChatTurn;
use crate::i18n::{FluentArgs, I18nCatalog};

/// Stable UI element key for the viewport Before/After comparison overlay container.
pub const VIEWPORT_COMPARE_OVERLAY_KEY: &str = "viewport-compare-overlay";
/// Stable UI element key for the floating Before/After comparison HUD bar.
pub const VIEWPORT_COMPARE_BAR_KEY: &str = "viewport-compare-bar";
/// Stable UI element key for the draggable vertical split-wipe divider handle.
pub const VIEWPORT_COMPARE_DIVIDER_KEY: &str = "viewport-compare-divider";
/// Stable UI element key for the quick Before/After comparison mode toggle button.
pub const VIEWPORT_COMPARE_TOGGLE_BTN_KEY: &str = "viewport-compare-toggle-btn";
/// Stable UI element key for the Exit Compare button.
pub const VIEWPORT_COMPARE_EXIT_BTN_KEY: &str = "viewport-compare-exit-btn";
/// Stable UI element key for the current comparison mode badge label.
pub const VIEWPORT_COMPARE_MODE_LABEL_KEY: &str = "viewport-compare-mode-label";

/// Default split-wipe position (centered horizontally across the fitted canvas).
pub const DEFAULT_SPLIT_POSITION: f32 = 0.5;
/// Minimum clamped split-wipe position (`5%` from the left edge of the fitted canvas).
pub const MIN_SPLIT_POSITION: f32 = 0.05;
/// Maximum clamped split-wipe position (`95%` from the left edge of the fitted canvas).
pub const MAX_SPLIT_POSITION: f32 = 0.95;

/// Visual display mode for the non-destructive Before/After viewport comparison overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CompareViewMode {
    #[default]
    SplitWipe,
    Before,
    After,
}

impl CompareViewMode {
    /// Returns the Fluent `.ftl` key naming this comparison mode.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::SplitWipe => "viewport-compare-split",
            Self::Before => "viewport-compare-before",
            Self::After => "viewport-compare-after",
        }
    }

    /// Cycles comparison modes: `SplitWipe -> Before -> After -> SplitWipe`.
    pub const fn next(self) -> Self {
        match self {
            Self::SplitWipe => Self::Before,
            Self::Before => Self::After,
            Self::After => Self::SplitWipe,
        }
    }
}

/// Active Before/After visual comparison session targeting one mutating AI turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnCompareSession {
    pub thread_id: String,
    pub turn_id: String,
    pub snapshot_link: TurnSnapshotLink,
    pub mode: CompareViewMode,
    pub split_position: f32,
    pub loading: bool,
    pub error: Option<String>,
}

/// Pure, deterministic state machine managing viewport Before/After visual comparison.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnCompareState {
    active: Option<TurnCompareSession>,
}

impl TurnCompareState {
    /// Creates an inactive comparison state.
    pub fn new() -> Self {
        Self { active: None }
    }

    /// Returns `true` while a Before/After comparison overlay is active.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Returns the active comparison session, if any.
    pub fn active(&self) -> Option<&TurnCompareSession> {
        self.active.as_ref()
    }

    /// Returns mutable access to the active comparison session, if any.
    pub fn active_mut(&mut self) -> Option<&mut TurnCompareSession> {
        self.active.as_mut()
    }

    /// Returns the active compared turn ID, if any.
    pub fn active_turn_id(&self) -> Option<&str> {
        self.active.as_ref().map(|s| s.turn_id.as_str())
    }

    /// Returns `true` when Compare mode is currently active for `(thread_id, turn_id)`.
    pub fn is_comparing_turn(&self, thread_id: &str, turn_id: &str) -> bool {
        self.active
            .as_ref()
            .is_some_and(|s| s.thread_id == thread_id && s.turn_id == turn_id)
    }

    /// Enters Compare mode for `(thread_id, turn_id)` in [`CompareViewMode::SplitWipe`] at
    /// [`DEFAULT_SPLIT_POSITION`].
    pub fn enter(&mut self, thread_id: String, turn_id: String, snapshot_link: TurnSnapshotLink) {
        self.active = Some(TurnCompareSession {
            thread_id,
            turn_id,
            snapshot_link,
            mode: CompareViewMode::SplitWipe,
            split_position: DEFAULT_SPLIT_POSITION,
            loading: true,
            error: None,
        });
    }

    /// Toggles Compare mode for `(thread_id, turn_id)`.
    ///
    /// Returns `true` if Compare mode is now active for that turn, or `false` if toggled off.
    pub fn toggle_turn(
        &mut self,
        thread_id: String,
        turn_id: String,
        snapshot_link: TurnSnapshotLink,
    ) -> bool {
        if self.is_comparing_turn(&thread_id, &turn_id) {
            self.dismiss();
            false
        } else {
            self.enter(thread_id, turn_id, snapshot_link);
            true
        }
    }

    /// Dismisses the active comparison overlay cleanly.
    pub fn dismiss(&mut self) {
        self.active = None;
    }

    /// Updates the split-wipe divider position clamped to [`MIN_SPLIT_POSITION`]..=[`MAX_SPLIT_POSITION`].
    /// Non-finite inputs (`NaN`, `±∞`) are safely ignored.
    pub fn set_split_position(&mut self, pos: f32) {
        if !pos.is_finite() {
            return;
        }
        if let Some(session) = self.active.as_mut() {
            session.split_position = pos.clamp(MIN_SPLIT_POSITION, MAX_SPLIT_POSITION);
        }
    }

    /// Explicitly switches the active comparison view mode.
    pub fn set_mode(&mut self, mode: CompareViewMode) {
        if let Some(session) = self.active.as_mut() {
            session.mode = mode;
        }
    }

    /// Cycles the active comparison view mode (`SplitWipe -> Before -> After -> SplitWipe`).
    pub fn toggle_before_after(&mut self) -> Option<CompareViewMode> {
        let session = self.active.as_mut()?;
        session.mode = session.mode.next();
        Some(session.mode)
    }

    /// Computes a clamped split-wipe position from a pointer X coordinate relative to `canvas_rect`
    /// (`[x, y, width, height]`) and switches the active session back to [`CompareViewMode::SplitWipe`].
    pub fn set_split_from_pointer_x(&mut self, pointer_x: f32, canvas_rect: [f32; 4]) {
        let [cx, _, cw, _] = canvas_rect;
        if !pointer_x.is_finite() || !cx.is_finite() || !cw.is_finite() || cw <= 0.0 {
            return;
        }
        let ratio = ((pointer_x - cx) / cw).clamp(MIN_SPLIT_POSITION, MAX_SPLIT_POSITION);
        if let Some(session) = self.active.as_mut() {
            session.mode = CompareViewMode::SplitWipe;
            session.split_position = ratio;
        }
    }

    /// Updates the loading indicator on the active comparison session.
    pub fn set_loading(&mut self, loading: bool) {
        if let Some(session) = self.active.as_mut() {
            session.loading = loading;
            if loading {
                session.error = None;
            }
        }
    }

    /// Records a localized load/render error on the active comparison session.
    pub fn set_error(&mut self, error: Option<String>) {
        if let Some(session) = self.active.as_mut() {
            session.loading = false;
            session.error = error;
        }
    }
}

/// Zoom- and pan-aligned overlay geometry for the Before/After viewport comparison pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompareOverlayLayout {
    pub canvas_rect: [f32; 4],
    pub divider_x: f32,
    pub before_clip_rect: [f32; 4],
    pub after_clip_rect: [f32; 4],
}

/// Computes the exact Before/After clip rectangles and split divider coordinate aligned with
/// `transform.fitted_rect` (honoring canvas zoom and pan with zero drift).
pub fn compute_compare_overlay_layout(
    transform: &CanvasViewportTransform,
    mode: CompareViewMode,
    split_position: f32,
) -> CompareOverlayLayout {
    let canvas_rect = transform.fitted_rect;
    let [cx, cy, cw, ch] = canvas_rect;
    let ratio = if split_position.is_finite() {
        split_position.clamp(MIN_SPLIT_POSITION, MAX_SPLIT_POSITION)
    } else {
        DEFAULT_SPLIT_POSITION
    };

    match mode {
        CompareViewMode::SplitWipe => {
            let before_w = cw * ratio;
            let after_w = (cw - before_w).max(0.0);
            let divider_x = cx + before_w;
            CompareOverlayLayout {
                canvas_rect,
                divider_x,
                before_clip_rect: [cx, cy, before_w, ch],
                after_clip_rect: [divider_x, cy, after_w, ch],
            }
        }
        CompareViewMode::Before => CompareOverlayLayout {
            canvas_rect,
            divider_x: cx + cw,
            before_clip_rect: [cx, cy, cw, ch],
            after_clip_rect: [cx + cw, cy, 0.0, ch],
        },
        CompareViewMode::After => CompareOverlayLayout {
            canvas_rect,
            divider_x: cx,
            before_clip_rect: [cx, cy, 0.0, ch],
            after_clip_rect: [cx, cy, cw, ch],
        },
    }
}

/// Localized view model rendered inside the compact Turn Receipt strip under a mutating AI turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnReceiptView {
    pub revision_label: String,
    pub summary_text: String,
    pub total_changes: usize,
    pub compare_label: String,
    pub compare_tooltip: String,
    pub undo_label: String,
    pub undo_tooltip: String,
}

/// Returns `true` when `turn` mutated the project (`pre_revision != post_revision`) and carries a
/// valid [`TurnSnapshotLink`] eligible for a Turn Receipt strip.
pub fn should_show_turn_receipt(turn: &ChatTurn) -> bool {
    turn.snapshot_link
        .as_ref()
        .is_some_and(|link| link.pre_revision != link.post_revision && link.validate().is_ok())
}

/// Builds a Fluent-localized [`TurnReceiptView`] from a turn's [`TurnSnapshotLink`] and optional
/// [`TurnDiffSummary`].
pub fn build_turn_receipt_view(
    catalog: &I18nCatalog,
    link: &TurnSnapshotLink,
    summary: Option<&TurnDiffSummary>,
    is_comparing: bool,
) -> TurnReceiptView {
    let mut rev_args = FluentArgs::new();
    rev_args.set("from", link.pre_revision.to_string());
    rev_args.set("to", link.post_revision.to_string());
    let revision_label = catalog.lookup_args("turn-receipt-rev", &rev_args);

    let total_changes = summary.map_or(0, TurnDiffSummary::total_changes);
    let summary_text = format_turn_diff_summary(catalog, summary);

    let compare_label = catalog.lookup(if is_comparing {
        "turn-receipt-compare-active"
    } else {
        "turn-receipt-compare"
    });
    let compare_tooltip = catalog.lookup("turn-receipt-compare-tooltip");
    let undo_label = catalog.lookup("turn-receipt-undo");
    let undo_tooltip = catalog.lookup("turn-receipt-undo-tooltip");

    TurnReceiptView {
        revision_label,
        summary_text,
        total_changes,
        compare_label,
        compare_tooltip,
        undo_label,
        undo_tooltip,
    }
}

fn format_turn_diff_summary(catalog: &I18nCatalog, summary: Option<&TurnDiffSummary>) -> String {
    let Some(diff) = summary else {
        return catalog.lookup("turn-receipt-summary-generic");
    };
    let mut parts: Vec<String> = Vec::new();
    let buckets = [
        (
            "turn-receipt-summary-deliverables",
            diff.deliverables.total_count(),
        ),
        ("turn-receipt-summary-layers", diff.layers.total_count()),
        ("turn-receipt-summary-clips", diff.clips.total_count()),
        (
            "turn-receipt-summary-variables",
            diff.variables.total_count(),
        ),
        (
            "turn-receipt-summary-copy-docs",
            diff.copy_docs.total_count(),
        ),
    ];
    for (key, count) in buckets {
        if count > 0 {
            let mut args = FluentArgs::new();
            args.set("count", count as i64);
            parts.push(catalog.lookup_args(key, &args));
        }
    }
    if parts.is_empty() {
        catalog.lookup("turn-receipt-summary-generic")
    } else {
        parts.join(" · ")
    }
}

/// Safety guard result evaluated before executing 1-click Undo turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnUndoGuard {
    Allowed,
    AgentTurnRunning,
    UnsavedCopyDocDrafts,
    MissingSnapshotLink,
}

/// Evaluates the safety preconditions for 1-click Undo turn (matching Time Travel Restore guards).
pub const fn check_turn_undo_guard(
    turn_running: bool,
    has_dirty_copy_docs: bool,
    has_snapshot_link: bool,
) -> TurnUndoGuard {
    if turn_running {
        return TurnUndoGuard::AgentTurnRunning;
    }
    if has_dirty_copy_docs {
        return TurnUndoGuard::UnsavedCopyDocDrafts;
    }
    if !has_snapshot_link {
        return TurnUndoGuard::MissingSnapshotLink;
    }
    TurnUndoGuard::Allowed
}

/// Maps a blocked [`TurnUndoGuard`] into its Fluent-localized explanation, or `None` when allowed.
pub fn localize_turn_undo_guard(catalog: &I18nCatalog, guard: TurnUndoGuard) -> Option<String> {
    let key = match guard {
        TurnUndoGuard::Allowed => return None,
        TurnUndoGuard::AgentTurnRunning => "time-travel-err-agent-running",
        TurnUndoGuard::UnsavedCopyDocDrafts => "time-travel-err-unsaved-copy-doc",
        TurnUndoGuard::MissingSnapshotLink => "turn-receipt-err-no-snapshot",
    };
    Some(catalog.lookup(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_link() -> TurnSnapshotLink {
        TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 3,
        }
    }

    #[test]
    fn compare_pointer_drag_ignores_degenerate_canvas_rects_and_non_finite_coords() {
        let mut state = TurnCompareState::new();
        state.enter("t1".to_string(), "turn-1".to_string(), test_link());
        state.set_split_position(0.4);
        state.set_split_from_pointer_x(f32::NAN, [0.0, 0.0, 200.0, 100.0]);
        assert!((state.active().expect("active").split_position - 0.4).abs() < 1e-6);
        state.set_split_from_pointer_x(100.0, [0.0, 0.0, 0.0, 100.0]);
        assert!((state.active().expect("active").split_position - 0.4).abs() < 1e-6);
        state.set_split_from_pointer_x(-500.0, [10.0, 20.0, 200.0, 100.0]);
        assert!(
            (state.active().expect("active").split_position - MIN_SPLIT_POSITION).abs() < 1e-6
        );
        state.set_split_from_pointer_x(9999.0, [10.0, 20.0, 200.0, 100.0]);
        assert!(
            (state.active().expect("active").split_position - MAX_SPLIT_POSITION).abs() < 1e-6
        );
    }

    #[test]
    fn turn_receipt_falls_back_to_generic_summary_when_diff_is_empty_or_absent() {
        let catalog = I18nCatalog::bundled().expect("bundled catalog");
        let link = test_link();
        let none_view = build_turn_receipt_view(&catalog, &link, None, false);
        let empty_view =
            build_turn_receipt_view(&catalog, &link, Some(&TurnDiffSummary::default()), false);
        assert_eq!(none_view.summary_text, catalog.lookup("turn-receipt-summary-generic"));
        assert_eq!(empty_view.summary_text, none_view.summary_text);
        assert_eq!(empty_view.total_changes, 0);
    }
}
