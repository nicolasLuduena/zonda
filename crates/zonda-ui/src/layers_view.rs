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
                    list_col = list_col.child(view_static_page_group(s, page));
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
                    list_col = list_col.child(view_timed_track_group(s, track));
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

fn view_static_page_group(s: &ShellState, page: &LayerPageGroup) -> El {
    let t = s.theme;
    let page_id = page.page_id.clone();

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
        .key(layer_page_toggle_key(&page_id))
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

    let select_page_id = page_id.clone();
    let header_title_btn = row()
        .key(format!("{}-select", layer_page_header_key(&page_id)))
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
        .key(layer_page_header_key(&page_id))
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
        .key(layer_page_group_key(&page_id))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(header_row);

    if !page.is_collapsed {
        let mut children_col = col()
            .key(format!("{}-children", layer_page_group_key(&page_id)))
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], t.border_subtle)
            .gap(4.0);

        let visible_entries = page.visible_layers();
        if visible_entries.is_empty() {
            let empty_page = s.catalog.lookup("layers-empty-page");
            children_col = children_col.child(view_empty_box(
                s,
                &format!("{}-empty", layer_page_group_key(&page_id)),
                empty_page,
            ));
        } else {
            for entry in visible_entries {
                children_col = children_col.child(view_layer_entry_card(s, entry));
            }
        }

        group_col = group_col.child(children_col);
    }

    group_col
}

fn view_layer_entry_card(s: &ShellState, entry: &LayerTreeEntry) -> El {
    let t = s.theme;
    let comp_id = entry.composition_id.clone();
    let page_id = entry.page_id.clone();
    let layer_id = entry.layer_id.clone();

    let kind_badge_text = s.catalog.lookup(entry.kind.badge_key());
    let kind_aria = s.catalog.lookup(entry.kind.label_key());

    let (kind_bg, kind_fg) = match entry.kind {
        LayerNodeKind::Image => (t.status_emerald_soft, t.status_emerald),
        LayerNodeKind::Text => (t.accent_amber_soft, t.accent_amber),
    };

    let select_page = page_id.clone();
    let select_layer = layer_id.clone();
    let top_row = row()
        .key(layer_item_key(&page_id, &layer_id))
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
                .key(layer_name_key(&page_id, &layer_id))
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
            el().key(format!("{}-kind", layer_item_key(&page_id, &layer_id)))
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
        .key(layer_move_up_key(&page_id, &layer_id))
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
        .key(layer_move_down_key(&page_id, &layer_id))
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
        .key(layer_visibility_key(&page_id, &layer_id))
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
            el().key(format!("{}-dot", layer_visibility_key(&page_id, &layer_id)))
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
    let lock_page = page_id.clone();
    let lock_layer = layer_id.clone();
    let btn_lock = row()
        .key(layer_lock_key(&page_id, &layer_id))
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
        .key(format!("{}-controls", layer_item_key(&page_id, &layer_id)))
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
        .key(format!("{}-card", layer_item_key(&page_id, &layer_id)))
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

fn view_timed_track_group(s: &ShellState, track: &TimedTrackGroup) -> El {
    let t = s.theme;
    let track_id = track.track_id.clone();

    let kind_label = match track.kind {
        TrackKind::Video => s.catalog.lookup("timeline-track-video"),
        TrackKind::Overlay => s.catalog.lookup("timeline-track-overlay"),
        TrackKind::Caption => s.catalog.lookup("timeline-track-captions"),
    };

    let toggle_track_id = track_id.clone();
    let toggle_btn = el()
        .key(layer_track_toggle_key(&track_id))
        .role("button")
        .label(track.name.clone())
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
        .key(format!("{}-header", layer_track_group_key(&track_id)))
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
        .key(layer_track_group_key(&track_id))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(header);

    if !track.is_collapsed {
        let mut clips_col = col()
            .key(format!("{}-clips", layer_track_group_key(&track_id)))
            .w_full()
            .min_w(0.0)
            .pl(8.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], t.border_subtle)
            .gap(3.0);

        if track.clips.is_empty() {
            let empty_lane = s.catalog.lookup("timeline-lane-empty");
            clips_col = clips_col.child(view_empty_box(
                s,
                &format!("{}-empty", layer_track_group_key(&track_id)),
                empty_lane,
            ));
        } else {
            for clip in &track.clips {
                let c_track = clip.track_id.clone();
                let c_id = clip.clip_id.clone();
                clips_col = clips_col.child(
                    row()
                        .key(layer_clip_item_key(&clip.track_id, &clip.clip_id))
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
