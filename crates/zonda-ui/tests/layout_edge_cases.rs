use std::collections::HashSet;

use zonda_ui::layout::{
    ChatPaneTab, DEFAULT_LEFT_WIDTH, DEFAULT_WINDOW_WIDTH, MAX_LEFT_WIDTH, MAX_RIGHT_WIDTH,
    MIN_CENTER_WIDTH, MIN_LEFT_WIDTH, MIN_RIGHT_WIDTH, PaneSlot, ResourceSection, SPLITTER_WIDTH,
    SplitterHandle, WorkspaceLayout, WorkspaceMode,
};
use zonda_ui::shell::LaunchConfig;

#[test]
fn launch_config_parses_layout_flag_variants_and_ignores_invalid() {
    let parse = |val: &str| {
        let args = vec!["--layout".to_string(), val.to_string()];
        LaunchConfig::from_extra_args(&args).layout
    };

    assert_eq!(parse("chat-first"), Some(WorkspaceMode::ChatFirst));
    assert_eq!(parse("CHAT"), Some(WorkspaceMode::ChatFirst));
    assert_eq!(parse("editor-first"), Some(WorkspaceMode::EditorFirst));
    assert_eq!(parse("studio"), Some(WorkspaceMode::EditorFirst));
    assert_eq!(parse("Editor"), Some(WorkspaceMode::EditorFirst));
    assert_eq!(parse("nonsense"), None);
}

#[test]
fn shrinking_viewport_clamps_both_side_panes_without_violating_min_center() {
    let mut layout = WorkspaceLayout::new(1920.0);
    layout.set_left_width(MAX_LEFT_WIDTH);
    layout.set_right_width(MAX_RIGHT_WIDTH);
    assert!((layout.resolved_widths().left - MAX_LEFT_WIDTH).abs() < 1e-3);
    assert!((layout.resolved_widths().right - MAX_RIGHT_WIDTH).abs() < 1e-3);

    // Shrink window all the way down to minimum supported width (860pt)
    layout.set_viewport_width(860.0);
    let w = layout.resolved_widths();
    assert!(w.left >= MIN_LEFT_WIDTH - 1e-3);
    assert!(w.center >= MIN_CENTER_WIDTH - 1e-3);
    assert!(w.right >= MIN_RIGHT_WIDTH - 1e-3);
    assert!((w.total() - 860.0).abs() < 1e-3);
}

#[test]
fn dynamic_bounds_reflect_remaining_center_budget() {
    let mut layout = WorkspaceLayout::new(DEFAULT_WINDOW_WIDTH);
    layout.set_right_width(520.0);
    let (min_l, max_l) = layout.left_width_bounds();
    assert!((min_l - MIN_LEFT_WIDTH).abs() < 1e-3);
    let avail = DEFAULT_WINDOW_WIDTH - 2.0 * SPLITTER_WIDTH;
    let expected_max_l = MAX_LEFT_WIDTH.min(avail - 520.0 - MIN_CENTER_WIDTH);
    assert!((max_l - expected_max_l).abs() < 1e-3);

    // Trying to push left beyond dynamic max must clamp and keep center >= MIN_CENTER_WIDTH
    let actual_left = layout.set_left_width(MAX_LEFT_WIDTH);
    assert!((actual_left - expected_max_l).abs() < 1e-3);
    assert!(layout.resolved_widths().center >= MIN_CENTER_WIDTH - 1e-3);
}

#[test]
fn all_pane_splitter_section_and_tab_element_keys_are_globally_unique() {
    let mut keys = HashSet::new();
    for slot in [PaneSlot::Resources, PaneSlot::Chat, PaneSlot::Canvas] {
        assert!(keys.insert(slot.element_key()), "duplicate key {}", slot.element_key());
    }
    for handle in [SplitterHandle::LeftCenter, SplitterHandle::CenterRight] {
        assert!(keys.insert(handle.element_key()), "duplicate key {}", handle.element_key());
    }
    for section in ResourceSection::ALL {
        assert!(keys.insert(section.element_key()), "duplicate key {}", section.element_key());
    }
    for tab in ChatPaneTab::ALL {
        assert!(keys.insert(tab.element_key()), "duplicate key {}", tab.element_key());
    }
    assert_eq!(DEFAULT_LEFT_WIDTH, 260.0);
}
