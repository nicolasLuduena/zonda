use std::collections::HashSet;

use rune::{El, Spring, Tx, col, el, row, text};
use zonda_doc::TrackKind;

use crate::i18n::FluentArgs;
use crate::layers::{
    CompositionLayerHierarchy, LayerNodeKind, LayerPageGroup, LayerReorderDirection,
    LayerTreeEntry, TimedTrackGroup, build_active_composition_layer_tree, layer_clip_item_key,
    layer_item_key, layer_lock_key, layer_move_down_key, layer_move_up_key, layer_name_key,
    layer_page_group_key, layer_page_header_key, layer_page_toggle_key, layer_track_group_key,
    layer_track_toggle_key, layer_visibility_key,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Ensures every emitted Rune element key within a single Layers tree render pass is unique,
/// preserving exact canonical keys for non-colliding IDs and appending `-dup-{n}` only on collision.
struct KeyDisambiguator {
    used: HashSet<String>,
}

impl KeyDisambiguator {
    fn new() -> Self {
        Self {
            used: HashSet::new(),
        }
    }

    fn claim(&mut self, base: String) -> String {
        if self.used.insert(base.clone()) {
            return base;
        }
        let mut suffix: usize = 2;
        loop {
            let candidate = format!("{base}-dup-{suffix}");
            if self.used.insert(candidate.clone()) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }
}

struct PageRenderKeys {
    group: String,
    header: String,
    header_select: String,
    toggle: String,
    children: String,
    empty: String,
}

fn claim_page_keys(keys: &mut KeyDisambiguator, page_id: &str) -> PageRenderKeys {
    let base_group = layer_page_group_key(page_id);
    let base_header = layer_page_header_key(page_id);
    let base_toggle = layer_page_toggle_key(page_id);
    PageRenderKeys {
        group: keys.claim(base_group.clone()),
        header: keys.claim(base_header.clone()),
        header_select: keys.claim(format!("{base_header}-select")),
        toggle: keys.claim(base_toggle),
        children: keys.claim(format!("{base_group}-children")),
        empty: keys.claim(format!("{base_group}-empty")),
    }
}

struct LayerRenderKeys {
    card: String,
    item: String,
    name: String,
    kind: String,
    move_up: String,
    move_down: String,
    visibility: String,
    visibility_dot: String,
    lock: String,
    controls: String,
}

fn claim_layer_keys(
    keys: &mut KeyDisambiguator,
    page_id: &str,
    layer_id: &str,
) -> LayerRenderKeys {
    let base_item = layer_item_key(page_id, layer_id);
    let base_name = layer_name_key(page_id, layer_id);
    let base_up = layer_move_up_key(page_id, layer_id);
    let base_down = layer_move_down_key(page_id, layer_id);
    let base_vis = layer_visibility_key(page_id, layer_id);
    let base_lock = layer_lock_key(page_id, layer_id);
    LayerRenderKeys {
        card: keys.claim(format!("{base_item}-card")),
        item: keys.claim(base_item.clone()),
        name: keys.claim(base_name),
        kind: keys.claim(format!("{base_item}-kind")),
        move_up: keys.claim(base_up),
        move_down: keys.claim(base_down),
        visibility: keys.claim(base_vis.clone()),
        visibility_dot: keys.claim(format!("{base_vis}-dot")),
        lock: keys.claim(base_lock),
        controls: keys.claim(format!("{base_item}-controls")),
    }
}

struct TrackRenderKeys {
    group: String,
    header: String,
    toggle: String,
    clips: String,
    empty: String,
}

fn claim_track_keys(keys: &mut KeyDisambiguator, track_id: &str) -> TrackRenderKeys {
    let base_group = layer_track_group_key(track_id);
    let base_toggle = layer_track_toggle_key(track_id);
    TrackRenderKeys {
        group: keys.claim(base_group.clone()),
        header: keys.claim(format!("{base_group}-header")),
        toggle: keys.claim(base_toggle),
        clips: keys.claim(format!("{base_group}-clips")),
        empty: keys.claim(format!("{base_group}-empty")),
    }
}

/// Renders the interactive Left Sidebar hierarchical Layers tree panel for the active Composition
/// (collapsible Page/Track containers, front-to-back stacking order, move up/down reorder,
/// visibility toggle, lock toggle, and bidirectional selection sync).
pub(crate) fn view_layers_sidebar_panel(s: &ShellState) -> El {
    let t = s.theme;

    let selected_layer_or_clip = s
        .layout
        .selection()
        .selected_layer_id
        .as_deref()
        .or_else(|| {
            s.selected_timeline_clip
                .as_ref()
                .map(|clip| clip.clip_id.as_str())
        });

    let tree = s.active_mirror.as_ref().and_then(|mirror| {
        build_active_composition_layer_tree(
            mirror.project(),
            s.layout.selection().selected_deliverable_id.as_deref(),
            s.selected_composition_id.as_deref(),
            s.selected_page_id.as_deref(),
            selected_layer_or_clip,
            &s.layers_panel,
        )
    });

    let Some(tree) = tree else {
        let empty_hint = s.catalog.lookup("layers-empty-no-composition");
        return col()
            .key("layers-sidebar-panel")
            .w_full()
            .min_w(0.0)
            .gap(5.0)
            .child(
                el().key("layers-empty-state")
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(7.0)
                    .radius(6.0)
                    .fill(t.bg_canvas)
                    .border(1.0, t.border_subtle)
                    .child(
                        text(empty_hint)
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .font(DirectionCTheme::sans(10.5, 400.0).lh(14.5))
                            .color(t.text_muted),
                    ),
            );
    };

    let mut keys = KeyDisambiguator::new();

    let mut total_args = FluentArgs::new();
    total_args.set("count", tree.total_layer_count as i64);
    let total_count_label = s.catalog.lookup_args("layers-page-count", &total_args);

    let comp_header = row()
        .key("layers-composition-header")
        .w_full()
        .min_w(0.0)
        .px(7.0)
        .py(5.0)
        .radius(6.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .items_center()
        .justify_between()
        .gap(5.0)
        .child(
            text(tree.composition_name)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            text(total_count_label)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                .color(t.accent_amber),
        );

    let mut list_col = col()
        .key("layers-tree-list")
        .w_full()
        .min_w(0.0)
        .gap(6.0);

    match tree.hierarchy {
        CompositionLayerHierarchy::Static { pages } => {
            if pages.is_empty() {
                let empty_hint = s.catalog.lookup("layers-empty-page");
                list_col = list_col.child(view_empty_box(s, "layers-empty-state", empty_hint));
            } else {
                for page in &pages {
                    list_col = list_col.child(view_static_page_group(s, page, &mut keys));
                }
            }
        }
        CompositionLayerHierarchy::Timed { tracks } => {
            let readonly_hint = s.catalog.lookup("layers-timed-readonly-hint");
            list_col = list_col.child(
                el().key("layers-timed-readonly-hint")
                    .w_full()
                    .min_w(0.0)
                    .px(7.0)
                    .py(5.0)
                    .radius(5.0)
                    .fill(t.bg_canvas)
                    .border(1.0, t.border_subtle)
                    .child(
                        text(readonly_hint)
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .font(DirectionCTheme::sans(10.0, 400.0).lh(13.5))
                            .color(t.text_muted),
                    ),
            );

            if tracks.is_empty() {
                let empty_hint = s.catalog.lookup("layers-empty-timed");
                list_col = list_col.child(view_empty_box(s, "layers-empty-state", empty_hint));
            } else {
                for track in &tracks {
                    list_col = list_col.child(view_timed_track_group(s, track, &mut keys));
                }
            }
        }
    }

    col()
        .key("layers-sidebar-panel")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(comp_header)
        .child(list_col)
}

fn view_empty_box(s: &ShellState, key: &str, message: String) -> El {
    let t = s.theme;
    el().key(key)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .radius(6.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .child(
            text(message)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(10.0, 400.0).lh(14.0))
                .color(t.text_muted),
        )
}

fn view_static_page_group(
    s: &ShellState,
    page: &LayerPageGroup,
    keys: &mut KeyDisambiguator,
) -> El {
    let t = s.theme;
    let page_id = page.page_id.clone();
    let page_keys = claim_page_keys(keys, &page_id);

    let mut toggle_args = FluentArgs::new();
    toggle_args.set("name", page.name.clone());
    let toggle_tip = if page.is_collapsed {
        s.catalog
            .lookup_args("layers-page-expand-tooltip", &toggle_args)
    } else {
        s.catalog
            .lookup_args("layers-page-collapse-tooltip", &toggle_args)
    };

    let mut count_args = FluentArgs::new();
    count_args.set("count", page.total_layer_count as i64);
    let count_text = s.catalog.lookup_args("layers-page-count", &count_args);

    let toggle_page_id = page_id.clone();
    let toggle_btn = el()
        .key(page_keys.toggle)
        .role("button")
        .label(toggle_tip.clone())
        .help(toggle_tip)
        .focusable(true)
        .size(20.0, 20.0)
        .radius(4.0)
        .fill(t.bg_surface)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.border_subtle)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.toggle_layer_container_collapsed(toggle_page_id.clone());
            tx.instant();
        })
        .child(
            text(if page.is_collapsed { ">" } else { "v" })
                .font(DirectionCTheme::mono_tabular(9.5, 700.0))
                .color(t.text_secondary),
        );

    let select_page_id = page_id;
    let header_title_btn = row()
        .key(page_keys.header_select)
        .role("button")
        .label(page.name.clone())
        .focusable(true)
        .focus_selected(page.is_active_page)
        .grow(1.0)
        .min_w(0.0)
        .h(22.0)
        .px(5.0)
        .radius(4.0)
        .fill(if page.is_active_page {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .justify_between()
        .gap(4.0)
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.select_layer_page_from_tree(select_page_id.clone());
            tx.instant();
        })
        .child(
            text(page.name.clone())
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    10.5,
                    if page.is_active_page { 600.0 } else { 500.0 },
                ))
                .color(if page.is_active_page {
                    t.text_primary
                } else {
                    t.text_secondary
                }),
        )
        .child(
            text(count_text)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.0, 500.0))
                .color(if page.is_active_page {
                    t.accent_amber
                } else {
                    t.text_muted
                }),
        );

    let header_row = row()
        .key(page_keys.header)
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .px(4.0)
        .radius(5.0)
        .fill(t.bg_canvas)
        .border(
            1.0,
            if page.is_active_page {
                t.accent_amber.alpha(0.45)
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .gap(4.0)
        .child(toggle_btn)
        .child(header_title_btn);

    let mut group_col = col()
        .key(page_keys.group)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(header_row);

    if !page.is_collapsed {
        let mut children_col = col()
            .key(page_keys.children)
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], t.border_subtle)
            .gap(4.0);

        let visible_entries = page.visible_layers();
        if visible_entries.is_empty() {
            let empty_page = s.catalog.lookup("layers-empty-page");
            children_col = children_col.child(view_empty_box(s, &page_keys.empty, empty_page));
        } else {
            for entry in visible_entries {
                children_col = children_col.child(view_layer_entry_card(s, entry, keys));
            }
        }

        group_col = group_col.child(children_col);
    }

    group_col
}

fn view_layer_entry_card(
    s: &ShellState,
    entry: &LayerTreeEntry,
    keys: &mut KeyDisambiguator,
) -> El {
    let t = s.theme;
    let comp_id = entry.composition_id.clone();
    let page_id = entry.page_id.clone();
    let layer_id = entry.layer_id.clone();
    let layer_keys = claim_layer_keys(keys, &page_id, &layer_id);

    let kind_badge_text = s.catalog.lookup(entry.kind.badge_key());
    let kind_aria = s.catalog.lookup(entry.kind.label_key());

    let (kind_bg, kind_fg) = match entry.kind {
        LayerNodeKind::Image => (t.status_emerald_soft, t.status_emerald),
        LayerNodeKind::Text => (t.accent_amber_soft, t.accent_amber),
    };

    let select_page = page_id.clone();
    let select_layer = layer_id.clone();
    let top_row = row()
        .key(layer_keys.item)
        .role("button")
        .label(format!("{} ({kind_aria})", entry.name))
        .focusable(true)
        .focus_selected(entry.is_selected)
        .w_full()
        .min_w(0.0)
        .h(22.0)
        .px(4.0)
        .radius(4.0)
        .fill(if entry.is_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .justify_between()
        .gap(4.0)
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.select_layer_from_tree(select_page.clone(), select_layer.clone());
            tx.instant();
        })
        .child(
            text(entry.name.clone())
                .key(layer_keys.name)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    10.5,
                    if entry.is_selected { 600.0 } else { 500.0 },
                ))
                .color(if !entry.visible {
                    t.text_muted
                } else if entry.is_selected {
                    t.text_primary
                } else {
                    t.text_secondary
                }),
        )
        .child(
            el().key(layer_keys.kind)
                .px(4.0)
                .py(1.0)
                .radius(3.0)
                .fill(kind_bg)
                .child(
                    text(kind_badge_text)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(8.5, 600.0))
                        .color(kind_fg),
                ),
        );

    // Move Up button (toward front of stacking order)
    let move_up_label = s.catalog.lookup("layers-move-up-label");
    let mut up_args = FluentArgs::new();
    up_args.set("name", entry.name.clone());
    let move_up_tip = s.catalog.lookup_args("layers-move-up-tooltip", &up_args);

    let up_comp = comp_id.clone();
    let up_page = page_id.clone();
    let up_layer = layer_id.clone();
    let can_up = entry.can_move_up;
    let btn_move_up = el()
        .key(layer_keys.move_up)
        .role("button")
        .label(move_up_label)
        .help(move_up_tip)
        .focusable(can_up)
        .size(20.0, 20.0)
        .radius(4.0)
        .fill(t.bg_surface)
        .hover_fill(if can_up {
            t.bg_surface_hover
        } else {
            t.bg_surface
        })
        .border(1.0, t.border_subtle)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_up {
                s.trigger_reorder_layer(
                    up_comp.clone(),
                    up_page.clone(),
                    up_layer.clone(),
                    LayerReorderDirection::Up,
                );
                tx.instant();
            }
        })
        .child(
            text("↑")
                .font(DirectionCTheme::mono_tabular(10.0, 700.0))
                .color(if can_up {
                    t.text_primary
                } else {
                    t.text_muted.alpha(0.45)
                }),
        );

    // Move Down button (toward back of stacking order)
    let move_down_label = s.catalog.lookup("layers-move-down-label");
    let mut down_args = FluentArgs::new();
    down_args.set("name", entry.name.clone());
    let move_down_tip = s
        .catalog
        .lookup_args("layers-move-down-tooltip", &down_args);

    let down_comp = comp_id.clone();
    let down_page = page_id.clone();
    let down_layer = layer_id.clone();
    let can_down = entry.can_move_down;
    let btn_move_down = el()
        .key(layer_keys.move_down)
        .role("button")
        .label(move_down_label)
        .help(move_down_tip)
        .focusable(can_down)
        .size(20.0, 20.0)
        .radius(4.0)
        .fill(t.bg_surface)
        .hover_fill(if can_down {
            t.bg_surface_hover
        } else {
            t.bg_surface
        })
        .border(1.0, t.border_subtle)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_down {
                s.trigger_reorder_layer(
                    down_comp.clone(),
                    down_page.clone(),
                    down_layer.clone(),
                    LayerReorderDirection::Down,
                );
                tx.instant();
            }
        })
        .child(
            text("↓")
                .font(DirectionCTheme::mono_tabular(10.0, 700.0))
                .color(if can_down {
                    t.text_primary
                } else {
                    t.text_muted.alpha(0.45)
                }),
        );

    // Visibility (Eye) toggle button
    let mut vis_args = FluentArgs::new();
    vis_args.set("name", entry.name.clone());
    let (vis_aria, vis_tip, vis_display) = if entry.visible {
        (
            s.catalog.lookup("layers-visibility-hide"),
            s.catalog
                .lookup_args("layers-visibility-hide-tooltip", &vis_args),
            s.catalog.lookup("layers-visibility-hide"),
        )
    } else {
        (
            s.catalog.lookup("layers-visibility-show"),
            s.catalog
                .lookup_args("layers-visibility-show-tooltip", &vis_args),
            s.catalog.lookup("layers-hidden-badge"),
        )
    };

    let vis_comp = comp_id.clone();
    let vis_page = page_id.clone();
    let vis_layer = layer_id.clone();
    let btn_visibility = row()
        .key(layer_keys.visibility)
        .role("button")
        .label(vis_aria)
        .help(vis_tip)
        .focusable(true)
        .focus_selected(entry.visible)
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .px(5.0)
        .radius(4.0)
        .fill(if entry.visible {
            t.status_emerald_soft
        } else {
            t.bg_surface
        })
        .hover_fill(t.bg_surface_hover)
        .border(
            1.0,
            if entry.visible {
                t.status_emerald.alpha(0.4)
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .justify_center()
        .gap(3.0)
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.trigger_toggle_layer_visibility(vis_comp.clone(), vis_page.clone(), vis_layer.clone());
            tx.instant();
        })
        .child(
            el().key(layer_keys.visibility_dot)
                .size(5.0, 5.0)
                .radius(3.0)
                .fill(if entry.visible {
                    t.status_emerald
                } else {
                    t.text_muted.alpha(0.45)
                })
                .a11y_hidden(),
        )
        .child(
            text(vis_display)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.5, 600.0))
                .color(if entry.visible {
                    t.status_emerald
                } else {
                    t.text_muted
                }),
        );

    // Lock toggle button
    let mut lock_args = FluentArgs::new();
    lock_args.set("name", entry.name.clone());
    let (lock_aria, lock_tip, lock_display) = if entry.locked {
        (
            s.catalog.lookup("layers-lock-unlock"),
            s.catalog
                .lookup_args("layers-lock-unlock-tooltip", &lock_args),
            s.catalog.lookup("layers-locked-badge"),
        )
    } else {
        (
            s.catalog.lookup("layers-lock-lock"),
            s.catalog.lookup_args("layers-lock-lock-tooltip", &lock_args),
            s.catalog.lookup("layers-lock-lock"),
        )
    };

    let lock_comp = comp_id;
    let lock_page = page_id;
    let lock_layer = layer_id;
    let btn_lock = row()
        .key(layer_keys.lock)
        .role("button")
        .label(lock_aria)
        .help(lock_tip)
        .focusable(true)
        .focus_selected(entry.locked)
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .px(5.0)
        .radius(4.0)
        .fill(if entry.locked {
            t.accent_amber_soft
        } else {
            t.bg_surface
        })
        .hover_fill(t.bg_surface_hover)
        .border(
            1.0,
            if entry.locked {
                t.accent_amber.alpha(0.5)
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .justify_center()
        .gap(3.0)
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.trigger_toggle_layer_lock(lock_comp.clone(), lock_page.clone(), lock_layer.clone());
            tx.instant();
        })
        .child(
            text(lock_display)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(9.5, 600.0))
                .color(if entry.locked {
                    t.accent_amber
                } else {
                    t.text_secondary
                }),
        );

    let controls_row = row()
        .key(layer_keys.controls)
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .items_center()
        .gap(3.0)
        .child(btn_move_up)
        .child(btn_move_down)
        .child(btn_visibility)
        .child(btn_lock);

    col()
        .key(layer_keys.card)
        .w_full()
        .min_w(0.0)
        .px(5.0)
        .py(4.0)
        .radius(5.0)
        .fill(if entry.is_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .border(
            1.0,
            if entry.is_selected {
                t.accent_amber.alpha(0.6)
            } else if entry.locked {
                t.accent_amber.alpha(0.28)
            } else {
                t.border_subtle
            },
        )
        .gap(3.0)
        .child(top_row)
        .child(controls_row)
}

fn view_timed_track_group(
    s: &ShellState,
    track: &TimedTrackGroup,
    keys: &mut KeyDisambiguator,
) -> El {
    let t = s.theme;
    let track_id = track.track_id.clone();
    let track_keys = claim_track_keys(keys, &track_id);

    let kind_label = match track.kind {
        TrackKind::Video => s.catalog.lookup("timeline-track-video"),
        TrackKind::Overlay => s.catalog.lookup("timeline-track-overlay"),
        TrackKind::Caption => s.catalog.lookup("timeline-track-captions"),
    };

    let mut toggle_args = FluentArgs::new();
    toggle_args.set("name", track.name.clone());
    let toggle_tip = if track.is_collapsed {
        s.catalog
            .lookup_args("layers-page-expand-tooltip", &toggle_args)
    } else {
        s.catalog
            .lookup_args("layers-page-collapse-tooltip", &toggle_args)
    };

    let toggle_track_id = track_id;
    let toggle_btn = el()
        .key(track_keys.toggle)
        .role("button")
        .label(toggle_tip.clone())
        .help(toggle_tip)
        .focusable(true)
        .size(20.0, 20.0)
        .radius(4.0)
        .fill(t.bg_surface)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.border_subtle)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.toggle_layer_container_collapsed(toggle_track_id.clone());
            tx.instant();
        })
        .child(
            text(if track.is_collapsed { ">" } else { "v" })
                .font(DirectionCTheme::mono_tabular(9.5, 700.0))
                .color(t.text_secondary),
        );

    let header = row()
        .key(track_keys.header)
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .px(5.0)
        .radius(5.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .items_center()
        .justify_between()
        .gap(4.0)
        .child(toggle_btn)
        .child(
            text(track.name.clone())
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(10.5, 600.0))
                .color(if track.visible {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        )
        .child(
            text(kind_label)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                .color(t.accent_amber),
        );

    let mut group_col = col()
        .key(track_keys.group)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(header);

    if !track.is_collapsed {
        let mut clips_col = col()
            .key(track_keys.clips)
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], t.border_subtle)
            .gap(3.0);

        if track.clips.is_empty() {
            let empty_lane = s.catalog.lookup("timeline-lane-empty");
            clips_col = clips_col.child(view_empty_box(s, &track_keys.empty, empty_lane));
        } else {
            for clip in &track.clips {
                let c_track = clip.track_id.clone();
                let c_id = clip.clip_id.clone();
                let clip_key = keys.claim(layer_clip_item_key(&clip.track_id, &clip.clip_id));
                clips_col = clips_col.child(
                    row()
                        .key(clip_key)
                        .role("button")
                        .label(clip.name.clone())
                        .focusable(true)
                        .focus_selected(clip.is_selected)
                        .w_full()
                        .min_w(0.0)
                        .h(22.0)
                        .px(6.0)
                        .radius(4.0)
                        .fill(if clip.is_selected {
                            t.bg_surface_raised
                        } else {
                            t.bg_canvas
                        })
                        .hover_fill(t.bg_surface_hover)
                        .border(
                            1.0,
                            if clip.is_selected {
                                t.accent_amber.alpha(0.55)
                            } else {
                                t.border_subtle
                            },
                        )
                        .items_center()
                        .motion(Spring::NONE)
                        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                            s.select_timeline_clip_from_tree(c_track.clone(), c_id.clone());
                            tx.instant();
                        })
                        .child(
                            text(clip.name.clone())
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(10.0, 500.0))
                                .color(if clip.is_selected {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                }),
                        ),
                );
            }
        }
        group_col = group_col.child(clips_col);
    }

    group_col
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_layer_key_vec(k: &LayerRenderKeys) -> Vec<&str> {
        vec![
            k.card.as_str(),
            k.item.as_str(),
            k.name.as_str(),
            k.kind.as_str(),
            k.move_up.as_str(),
            k.move_down.as_str(),
            k.visibility.as_str(),
            k.visibility_dot.as_str(),
            k.lock.as_str(),
            k.controls.as_str(),
        ]
    }

    #[test]
    fn key_disambiguator_preserves_canonical_keys_and_resolves_case_and_dash_collisions() {
        let mut keys = KeyDisambiguator::new();

        // Case-folding collision: "Layer-1" vs "layer-1" on the same page
        let first_case = claim_layer_keys(&mut keys, "page-1", "Layer-1");
        let second_case = claim_layer_keys(&mut keys, "page-1", "layer-1");
        assert_eq!(first_case.item, "layer-item-page-1-layer-1");
        assert_eq!(second_case.item, "layer-item-page-1-layer-1-dup-2");
        assert_eq!(first_case.visibility, "btn-layer-visibility-page-1-layer-1");
        assert_eq!(
            second_case.visibility,
            "btn-layer-visibility-page-1-layer-1-dup-2"
        );
        assert_eq!(first_case.lock, "btn-layer-lock-page-1-layer-1");
        assert_eq!(second_case.lock, "btn-layer-lock-page-1-layer-1-dup-2");

        // Dash-joining collision: ("p-1", "a") vs ("p", "1-a") across pages
        let first_join = claim_layer_keys(&mut keys, "p-1", "a");
        let second_join = claim_layer_keys(&mut keys, "p", "1-a");
        assert_eq!(first_join.item, "layer-item-p-1-a");
        assert_eq!(second_join.item, "layer-item-p-1-a-dup-2");
        assert_eq!(first_join.move_up, "btn-layer-move-up-p-1-a");
        assert_eq!(second_join.move_up, "btn-layer-move-up-p-1-a-dup-2");

        // Confirm every single emitted key across all 4 entries is globally unique
        let mut all = Vec::new();
        all.extend(collect_layer_key_vec(&first_case));
        all.extend(collect_layer_key_vec(&second_case));
        all.extend(collect_layer_key_vec(&first_join));
        all.extend(collect_layer_key_vec(&second_join));
        let unique: HashSet<&str> = all.iter().copied().collect();
        assert_eq!(all.len(), unique.len(), "all emitted keys must be unique");
    }

    #[test]
    fn key_disambiguator_resolves_colliding_page_and_track_ids() {
        let mut keys = KeyDisambiguator::new();

        let p1 = claim_page_keys(&mut keys, "Page-1");
        let p2 = claim_page_keys(&mut keys, "page-1");
        assert_eq!(p1.group, "layer-page-group-page-1");
        assert_eq!(p2.group, "layer-page-group-page-1-dup-2");
        assert_eq!(p1.toggle, "btn-layer-page-toggle-page-1");
        assert_eq!(p2.toggle, "btn-layer-page-toggle-page-1-dup-2");

        let t1 = claim_track_keys(&mut keys, "Track:1");
        let t2 = claim_track_keys(&mut keys, "track-1");
        assert_eq!(t1.group, "layer-track-group-track-1");
        assert_eq!(t2.group, "layer-track-group-track-1-dup-2");
        assert_eq!(t1.toggle, "btn-layer-track-toggle-track-1");
        assert_eq!(t2.toggle, "btn-layer-track-toggle-track-1-dup-2");
    }
}
