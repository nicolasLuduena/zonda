/// Default initial desktop window width in logical points.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1160.0;
/// Default left Resources sidebar width in logical points.
pub const DEFAULT_LEFT_WIDTH: f32 = 260.0;
/// Default right Canvas & Preview pane width in Chat-First mode.
pub const DEFAULT_CHAT_FIRST_RIGHT_WIDTH: f32 = 430.0;
/// Default right Chat & Inspector pane width in Editor-First mode (leaves large Center Canvas).
pub const DEFAULT_EDITOR_FIRST_RIGHT_WIDTH: f32 = 330.0;
/// Interactive hit-target width of each vertical pane splitter handle.
pub const SPLITTER_WIDTH: f32 = 6.0;

/// Minimum width of the Left Resources sidebar so controls never collapse.
pub const MIN_LEFT_WIDTH: f32 = 220.0;
/// Maximum width of the Left Resources sidebar.
pub const MAX_LEFT_WIDTH: f32 = 420.0;
/// Minimum width of the Center Primary pane (Chat & Copy or Canvas & Multi-Track Timeline).
pub const MIN_CENTER_WIDTH: f32 = 300.0;
/// Minimum width of the Right Secondary pane (Canvas & Preview or Chat & Inspector).
pub const MIN_RIGHT_WIDTH: f32 = 280.0;
/// Maximum width of the Right Secondary pane.
pub const MAX_RIGHT_WIDTH: f32 = 680.0;

/// Swappable workspace arrangement modes in `zonda-ui`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkspaceMode {
    /// Default mode: Left = Resources, Center = Chat & Copy, Right = Canvas & compact Timeline/Slide Strip.
    #[default]
    ChatFirst,
    /// Studio mode: Left = Resources, Center = Large Canvas & Multi-Track Timeline, Right = Chat & Inspector.
    EditorFirst,
}

impl WorkspaceMode {
    /// Toggles between `ChatFirst` and `EditorFirst`.
    pub const fn toggle(self) -> Self {
        match self {
            Self::ChatFirst => Self::EditorFirst,
            Self::EditorFirst => Self::ChatFirst,
        }
    }

    /// Returns the left-to-right horizontal ordering of the three primary pane slots.
    pub const fn pane_order(self) -> [PaneSlot; 3] {
        match self {
            Self::ChatFirst => [PaneSlot::Resources, PaneSlot::Chat, PaneSlot::Canvas],
            Self::EditorFirst => [PaneSlot::Resources, PaneSlot::Canvas, PaneSlot::Chat],
        }
    }

    /// Returns the pane slot rendered in the Center Primary region.
    pub const fn center_slot(self) -> PaneSlot {
        match self {
            Self::ChatFirst => PaneSlot::Chat,
            Self::EditorFirst => PaneSlot::Canvas,
        }
    }

    /// Returns the pane slot rendered in the Right Secondary region.
    pub const fn right_slot(self) -> PaneSlot {
        match self {
            Self::ChatFirst => PaneSlot::Canvas,
            Self::EditorFirst => PaneSlot::Chat,
        }
    }

    /// Returns the Fluent `.ftl` key for this mode's button label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::ChatFirst => "layout-mode-chat-first",
            Self::EditorFirst => "layout-mode-editor-first",
        }
    }

    /// Returns the Fluent `.ftl` key for this mode's hover tooltip.
    pub const fn tooltip_key(self) -> &'static str {
        match self {
            Self::ChatFirst => "layout-mode-chat-first-tooltip",
            Self::EditorFirst => "layout-mode-editor-first-tooltip",
        }
    }

    /// Parses an optional `--layout` CLI argument without panicking on invalid input.
    pub fn from_cli_arg(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat-first" | "chat" => Some(Self::ChatFirst),
            "editor-first" | "editor" | "studio" => Some(Self::EditorFirst),
            _ => None,
        }
    }
}

/// Stable logical identity of each of the three resizable workspace pane slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSlot {
    /// Left Resources sidebar (Projects Switcher + U3a–U3e panels).
    Resources,
    /// Chat & Copy / Chat & Inspector slot (U5a–U5e).
    Chat,
    /// Canvas & Timeline / Slide Strip slot (U4a–U4e).
    Canvas,
}

impl PaneSlot {
    /// Returns the stable Rune element key for this pane container.
    pub const fn element_key(self) -> &'static str {
        match self {
            Self::Resources => "pane-slot-resources",
            Self::Chat => "pane-slot-chat",
            Self::Canvas => "pane-slot-canvas",
        }
    }

    /// Returns the mode-aware Fluent `.ftl` key for this pane's header title.
    pub const fn title_key(self, mode: WorkspaceMode) -> &'static str {
        match (self, mode) {
            (Self::Resources, _) => "pane-resources-title",
            (Self::Chat, WorkspaceMode::ChatFirst) => "pane-chat-copy-title",
            (Self::Chat, WorkspaceMode::EditorFirst) => "pane-chat-inspector-title",
            (Self::Canvas, WorkspaceMode::ChatFirst) => "pane-canvas-compact-title",
            (Self::Canvas, WorkspaceMode::EditorFirst) => "pane-canvas-studio-title",
        }
    }

    /// Returns the mode-aware Fluent `.ftl` key for this pane's descriptive subtitle.
    pub const fn subtitle_key(self, mode: WorkspaceMode) -> &'static str {
        match (self, mode) {
            (Self::Resources, _) => "pane-resources-subtitle",
            (Self::Chat, WorkspaceMode::ChatFirst) => "pane-chat-copy-subtitle",
            (Self::Chat, WorkspaceMode::EditorFirst) => "pane-chat-inspector-subtitle",
            (Self::Canvas, WorkspaceMode::ChatFirst) => "pane-canvas-compact-subtitle",
            (Self::Canvas, WorkspaceMode::EditorFirst) => "pane-canvas-studio-subtitle",
        }
    }
}

/// Interactive vertical splitter handles between adjacent workspace panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitterHandle {
    /// Resizes the boundary between the Left Resources sidebar and the Center Primary pane.
    LeftCenter,
    /// Resizes the boundary between the Center Primary pane and the Right Secondary pane.
    CenterRight,
}

impl SplitterHandle {
    /// Returns the stable Rune element key for this splitter handle.
    pub const fn element_key(self) -> &'static str {
        match self {
            Self::LeftCenter => "splitter-left-center",
            Self::CenterRight => "splitter-center-right",
        }
    }

    /// Returns the Fluent `.ftl` key for this splitter's accessible label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::LeftCenter => "splitter-left-center-label",
            Self::CenterRight => "splitter-center-right-label",
        }
    }

    /// Returns the Fluent `.ftl` key for this splitter's hover tooltip.
    pub const fn tooltip_key(self) -> &'static str {
        match self {
            Self::LeftCenter => "splitter-left-center-tooltip",
            Self::CenterRight => "splitter-center-right-tooltip",
        }
    }
}

/// Slot sections in the Left Resources sidebar reserved for U3a–U3e panels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ResourceSection {
    #[default]
    Deliverables,
    Layers,
    Media,
    BrandPresets,
    Skills,
}

impl ResourceSection {
    /// Ordered list of Left Sidebar resource slot sections.
    pub const ALL: [Self; 5] = [
        Self::Deliverables,
        Self::Layers,
        Self::Media,
        Self::BrandPresets,
        Self::Skills,
    ];

    /// Returns the stable Rune element key for this resource slot row.
    pub const fn element_key(self) -> &'static str {
        match self {
            Self::Deliverables => "resource-slot-deliverables",
            Self::Layers => "resource-slot-layers",
            Self::Media => "resource-slot-media",
            Self::BrandPresets => "resource-slot-brand-presets",
            Self::Skills => "resource-slot-skills",
        }
    }

    /// Returns the Fluent `.ftl` key for this resource slot label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Deliverables => "resource-section-deliverables",
            Self::Layers => "resource-section-layers",
            Self::Media => "resource-section-media",
            Self::BrandPresets => "resource-section-brand-presets",
            Self::Skills => "resource-section-skills",
        }
    }
}

/// Sub-tabs inside the Chat / Copy / Transcript / Inspector pane reserved for U5a–U5e surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChatPaneTab {
    #[default]
    Chat,
    CopyDoc,
    Transcript,
    Inspector,
}

impl ChatPaneTab {
    /// Ordered list of Chat pane tabs.
    pub const ALL: [Self; 4] = [Self::Chat, Self::CopyDoc, Self::Transcript, Self::Inspector];

    /// Returns the stable Rune element key for this tab button.
    pub const fn element_key(self) -> &'static str {
        match self {
            Self::Chat => "chat-tab-chat",
            Self::CopyDoc => "chat-tab-copy",
            Self::Transcript => "chat-tab-transcript",
            Self::Inspector => "chat-tab-inspector",
        }
    }

    /// Returns the Fluent `.ftl` key for this tab label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Chat => "chat-tab-chat",
            Self::CopyDoc => "chat-tab-copy",
            Self::Transcript => "chat-tab-transcript",
            Self::Inspector => "chat-tab-inspector",
        }
    }

    /// Returns a balanced flex-grow weight so longer localized labels (e.g. Spanish
    /// `Transcripción`) fit comfortably inside the 330pt Editor-First right pane without clipping.
    pub const fn tab_flex_weight(self) -> f32 {
        match self {
            Self::Chat => 0.72,
            Self::CopyDoc => 0.98,
            Self::Transcript => 1.38,
            Self::Inspector => 0.98,
        }
    }
}

/// Active workspace selection state preserved across Chat-First <-> Editor-First switches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSelection {
    pub selected_deliverable_id: Option<String>,
    pub selected_layer_id: Option<String>,
    pub active_resource_section: ResourceSection,
    pub active_chat_tab: ChatPaneTab,
}

/// Concrete clamped pixel widths for the three workspace panes and two splitters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedPaneWidths {
    pub left: f32,
    pub center: f32,
    pub right: f32,
    pub splitter: f32,
}

impl ResolvedPaneWidths {
    /// Total horizontal width occupied by the three panes and both splitters.
    pub fn total(self) -> f32 {
        self.left + self.center + self.right + 2.0 * self.splitter
    }
}

/// Pure, deterministic state machine for Zonda's swappable 3-pane resizable workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceLayout {
    mode: WorkspaceMode,
    left_width: f32,
    chat_first_right_width: f32,
    editor_first_right_width: f32,
    viewport_width: f32,
    selection: WorkspaceSelection,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self::new(DEFAULT_WINDOW_WIDTH)
    }
}

impl WorkspaceLayout {
    /// Creates a new workspace layout in `WorkspaceMode::ChatFirst` with validated defaults.
    pub fn new(viewport_width: f32) -> Self {
        Self {
            mode: WorkspaceMode::ChatFirst,
            left_width: DEFAULT_LEFT_WIDTH,
            chat_first_right_width: DEFAULT_CHAT_FIRST_RIGHT_WIDTH,
            editor_first_right_width: DEFAULT_EDITOR_FIRST_RIGHT_WIDTH,
            viewport_width: sanitize_viewport(viewport_width),
            selection: WorkspaceSelection::default(),
        }
    }

    /// Returns the active workspace mode (`ChatFirst` or `EditorFirst`).
    pub fn mode(&self) -> WorkspaceMode {
        self.mode
    }

    /// Switches to `mode` while preserving active selection state and left sidebar width.
    pub fn set_mode(&mut self, mode: WorkspaceMode) {
        self.mode = mode;
    }

    /// Toggles between `ChatFirst` and `EditorFirst`, preserving selection and left width.
    pub fn toggle_mode(&mut self) -> WorkspaceMode {
        self.mode = self.mode.toggle();
        self.mode
    }

    /// Returns the current left-to-right pane ordering.
    pub fn pane_order(&self) -> [PaneSlot; 3] {
        self.mode.pane_order()
    }

    /// Returns the last observed logical viewport width.
    pub fn viewport_width(&self) -> f32 {
        self.viewport_width
    }

    /// Updates the logical viewport width, safely ignoring non-finite inputs and clamping negatives.
    pub fn set_viewport_width(&mut self, width: f32) {
        if !width.is_finite() {
            return;
        }
        self.viewport_width = width.max(0.0);
    }

    /// Computes exact clamped pane widths that fit `viewport_width` without collapsing any pane
    /// below its minimum (when `viewport_width` can accommodate the minimums) or producing NaN/Inf.
    pub fn resolved_widths(&self) -> ResolvedPaneWidths {
        let total_splitters = 2.0 * SPLITTER_WIDTH;
        let min_sum = MIN_LEFT_WIDTH + MIN_CENTER_WIDTH + MIN_RIGHT_WIDTH;
        let avail = (self.viewport_width - total_splitters).max(0.0);

        if avail >= min_sum {
            let max_left = MAX_LEFT_WIDTH.min(avail - MIN_CENTER_WIDTH - MIN_RIGHT_WIDTH);
            let left = self.left_width.clamp(MIN_LEFT_WIDTH, max_left.max(MIN_LEFT_WIDTH));

            let max_right = MAX_RIGHT_WIDTH.min(avail - left - MIN_CENTER_WIDTH);
            let right = self
                .active_right_width()
                .clamp(MIN_RIGHT_WIDTH, max_right.max(MIN_RIGHT_WIDTH));

            let center = (avail - left - right).max(MIN_CENTER_WIDTH);
            ResolvedPaneWidths {
                left,
                center,
                right,
                splitter: SPLITTER_WIDTH,
            }
        } else {
            let splitter = if self.viewport_width >= total_splitters {
                SPLITTER_WIDTH
            } else {
                (self.viewport_width * 0.5).max(0.0)
            };
            let usable = (self.viewport_width - 2.0 * splitter).max(0.0);
            let scale = usable / min_sum;
            let left = (MIN_LEFT_WIDTH * scale).max(0.0);
            let right = (MIN_RIGHT_WIDTH * scale).max(0.0);
            let center = (usable - left - right).max(0.0);
            ResolvedPaneWidths {
                left,
                center,
                right,
                splitter,
            }
        }
    }

    /// Returns the dynamic `(min, max)` bounds for the Left Resources pane given current viewport
    /// and Right pane width so Center never collapses below `MIN_CENTER_WIDTH`.
    pub fn left_width_bounds(&self) -> (f32, f32) {
        let avail = (self.viewport_width - 2.0 * SPLITTER_WIDTH).max(0.0);
        let current_right = self.resolved_widths().right;
        let max_by_center = (avail - current_right - MIN_CENTER_WIDTH).max(MIN_LEFT_WIDTH);
        let max_left = MAX_LEFT_WIDTH.min(max_by_center).max(MIN_LEFT_WIDTH);
        (MIN_LEFT_WIDTH, max_left)
    }

    /// Returns the dynamic `(min, max)` bounds for the Right Secondary pane given current viewport
    /// and Left pane width so Center never collapses below `MIN_CENTER_WIDTH`.
    pub fn right_width_bounds(&self) -> (f32, f32) {
        let avail = (self.viewport_width - 2.0 * SPLITTER_WIDTH).max(0.0);
        let current_left = self.resolved_widths().left;
        let max_by_center = (avail - current_left - MIN_CENTER_WIDTH).max(MIN_RIGHT_WIDTH);
        let max_right = MAX_RIGHT_WIDTH.min(max_by_center).max(MIN_RIGHT_WIDTH);
        (MIN_RIGHT_WIDTH, max_right)
    }

    /// Sets the Left Resources pane width, clamping cleanly to `left_width_bounds()`.
    /// Ignores non-finite values and returns the effective resolved left width.
    pub fn set_left_width(&mut self, requested: f32) -> f32 {
        if !requested.is_finite() {
            return self.resolved_widths().left;
        }
        let (min_w, max_w) = self.left_width_bounds();
        let clamped = requested.clamp(min_w, max_w);
        self.left_width = clamped;
        self.resolved_widths().left
    }

    /// Sets the Right Secondary pane width for the active mode, clamping cleanly to
    /// `right_width_bounds()`. Ignores non-finite values and returns the effective right width.
    pub fn set_right_width(&mut self, requested: f32) -> f32 {
        if !requested.is_finite() {
            return self.resolved_widths().right;
        }
        let (min_w, max_w) = self.right_width_bounds();
        let clamped = requested.clamp(min_w, max_w);
        match self.mode {
            WorkspaceMode::ChatFirst => self.chat_first_right_width = clamped,
            WorkspaceMode::EditorFirst => self.editor_first_right_width = clamped,
        }
        self.resolved_widths().right
    }

    /// Applies a pointer drag delta `dx` relative to the pane's width at drag start.
    ///
    /// - `LeftCenter`: dragging right (`+dx`) widens Left and narrows Center.
    /// - `CenterRight`: dragging left (`-dx`) widens Right and narrows Center; dragging right
    ///   (`+dx`) shrinks Right and widens Center.
    pub fn resize_splitter_from_start(
        &mut self,
        handle: SplitterHandle,
        start_width: f32,
        dx: f32,
    ) -> f32 {
        if !start_width.is_finite() || !dx.is_finite() {
            return match handle {
                SplitterHandle::LeftCenter => self.resolved_widths().left,
                SplitterHandle::CenterRight => self.resolved_widths().right,
            };
        }
        match handle {
            SplitterHandle::LeftCenter => self.set_left_width(start_width + dx),
            SplitterHandle::CenterRight => self.set_right_width(start_width - dx),
        }
    }

    /// Resets pane widths back to the default tactile proportions while preserving mode and selection.
    pub fn reset_widths(&mut self) {
        self.left_width = DEFAULT_LEFT_WIDTH;
        self.chat_first_right_width = DEFAULT_CHAT_FIRST_RIGHT_WIDTH;
        self.editor_first_right_width = DEFAULT_EDITOR_FIRST_RIGHT_WIDTH;
    }

    /// Borrows the preserved workspace selection state.
    pub fn selection(&self) -> &WorkspaceSelection {
        &self.selection
    }

    /// Mutably borrows the preserved workspace selection state.
    pub fn selection_mut(&mut self) -> &mut WorkspaceSelection {
        &mut self.selection
    }

    fn active_right_width(&self) -> f32 {
        match self.mode {
            WorkspaceMode::ChatFirst => self.chat_first_right_width,
            WorkspaceMode::EditorFirst => self.editor_first_right_width,
        }
    }
}

fn sanitize_viewport(width: f32) -> f32 {
    if width.is_finite() {
        width.max(0.0)
    } else {
        DEFAULT_WINDOW_WIDTH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_widths_restores_defaults_without_changing_mode_or_selection() {
        let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
        layout.set_mode(WorkspaceMode::EditorFirst);
        layout.selection_mut().active_resource_section = ResourceSection::Skills;
        layout.set_left_width(360.0);
        layout.set_right_width(420.0);

        layout.reset_widths();
        assert_eq!(layout.mode(), WorkspaceMode::EditorFirst);
        assert_eq!(
            layout.selection().active_resource_section,
            ResourceSection::Skills
        );
        let w = layout.resolved_widths();
        assert!((w.left - DEFAULT_LEFT_WIDTH).abs() < 1e-3);
        assert!((w.right - DEFAULT_EDITOR_FIRST_RIGHT_WIDTH).abs() < 1e-3);
    }

    #[test]
    fn mode_specific_right_widths_remain_independent_across_toggles() {
        let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
        layout.set_right_width(470.0);
        layout.toggle_mode();
        assert!((layout.resolved_widths().right - DEFAULT_EDITOR_FIRST_RIGHT_WIDTH).abs() < 1e-3);
        layout.set_right_width(355.0);
        layout.toggle_mode();
        assert!((layout.resolved_widths().right - 470.0).abs() < 1e-3);
        layout.toggle_mode();
        assert!((layout.resolved_widths().right - 355.0).abs() < 1e-3);
    }

    #[test]
    fn min_window_width_fits_all_three_panes_without_violating_minimums() {
        let layout = WorkspaceLayout::new(860.0);
        let w = layout.resolved_widths();
        assert!(w.left >= MIN_LEFT_WIDTH);
        assert!(w.center >= MIN_CENTER_WIDTH);
        assert!(w.right >= MIN_RIGHT_WIDTH);
        assert!((w.total() - 860.0).abs() < 1e-3);
    }
}
