use rune::tok::motion;
use rune::{Color, El, Key, KeyEvent, ScrollSpec, Spring, Tx, col, el, row, text, text_input};

use crate::daemon::{ReadOnlyMirror, TimeTravelSnapshot, TimeTravelSnapshotKind};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::palette::format_shortcut_display;
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;
use crate::time_travel::{
    SnapshotFilter, TIME_TRAVEL_LABEL_INPUT_KEY, build_snapshot_summary,
};

const DRAWER_WIDTH: f32 = 392.0;

/// Returns true when `ev` is `Ctrl+Shift+H` / `Cmd+Shift+H` (Time Travel toggle shortcut).
pub(crate) fn is_time_travel_shortcut(ev: &KeyEvent) -> bool {
    if !ev.mods.shift || ev.mods.alt {
        return false;
    }
    if ev.is_command('h') {
        return true;
    }
    (ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
        && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("h"))
}

/// Renders the right-docked Direction C Time Travel Snapshot drawer overlay.
pub(crate) fn view_time_travel_drawer(s: &ShellState) -> El {
    let t = s.theme;
    let drawer_title = s.catalog.lookup("time-travel-drawer-title");

    let mut list_col = col()
        .key("time-travel-list")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(16.0)
        .py(12.0)
        .gap(8.0);

    if let Some(err_msg) = s.time_travel.error() {
        list_col = list_col.child(
            el().key("time-travel-error-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.4))
                .child(
                    text(err_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.status_error),
                ),
        );
    } else if let Some(notice) = s.time_travel.notice() {
        list_col = list_col.child(
            el().key("time-travel-notice")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(t.status_emerald_soft)
                .border(1.0, t.status_emerald.alpha(0.35))
                .child(
                    text(notice.to_string())
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.status_emerald),
                ),
        );
    }

    let visible = s.time_travel.visible_snapshots();
    if visible.is_empty() {
        let empty_text = s.catalog.lookup("time-travel-empty");
        list_col = list_col.child(
            el().key("time-travel-empty")
                .w_full()
                .min_w(0.0)
                .px(14.0)
                .py(18.0)
                .radius(8.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .child(
                    text(empty_text)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 400.0).lh(17.5))
                        .color(t.text_muted),
                ),
        );
    } else {
        let restore_btn_label = s.catalog.lookup("time-travel-restore-btn");
        let restore_tooltip = s.catalog.lookup("time-travel-restore-tooltip");
        let selected_id = s.time_travel.selected_snapshot_id();
        let visible_limit = s.time_travel.visible_limit();
        for (idx, snap) in visible.iter().take(visible_limit).enumerate() {
            list_col = list_col.child(view_snapshot_card(
                s,
                idx,
                snap,
                selected_id == Some(snap.snapshot_id.as_str()),
                &restore_btn_label,
                &restore_tooltip,
            ));
        }
        let remaining = visible.len().saturating_sub(visible_limit);
        if remaining > 0 {
            let mut more_args = FluentArgs::new();
            more_args.set("count", remaining as i64);
            let show_more_label = s.catalog.lookup_args("time-travel-show-more", &more_args);
            list_col = list_col.child(
                el().key("time-travel-show-more-btn")
                    .role("button")
                    .label(show_more_label.clone())
                    .focusable(true)
                    .w_full()
                    .h(30.0)
                    .px(12.0)
                    .radius(6.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .border(1.0, t.border_strong)
                    .center()
                    .motion(motion::SNAPPY)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        s.time_travel.show_more();
                    })
                    .child(
                        text(show_more_label)
                            .truncate()
                            .font(DirectionCTheme::sans(11.5, 600.0))
                            .color(t.text_primary),
                    ),
            );
        }
    }

    let drawer = col()
        .key("time-travel-drawer")
        .role("dialog")
        .label(drawer_title.clone())
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_strong)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut ShellState| {})
        .child(view_drawer_header(s, drawer_title))
        .child(view_undo_redo_bar(s))
        .child(view_create_section(s))
        .child(view_filter_bar(s))
        .child(list_col);

    row()
        .key("time-travel-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(Color::srgb(0x09090B).alpha(0.56))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.time_travel.close();
        })
        .child(drawer)
}

fn view_drawer_header(s: &ShellState, drawer_title: String) -> El {
    let t = s.theme;
    let drawer_subtitle = s.catalog.lookup("time-travel-drawer-subtitle");
    let close_label = s.catalog.lookup("time-travel-close-label");

    row()
        .key("time-travel-header")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .key("time-travel-header-titles")
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(drawer_title)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(14.5, 600.0))
                        .color(t.text_primary),
                )
                .child(
                    text(drawer_subtitle)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                ),
        )
        .child(
            el().key("time-travel-close-btn")
                .role("button")
                .label(close_label)
                .focusable(true)
                .size(28.0, 28.0)
                .radius(6.0)
                .fill(t.bg_canvas)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(motion::SNAPPY)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.time_travel.close();
                })
                .child(
                    text("×")
                        .font(DirectionCTheme::mono_tabular(14.0, 600.0))
                        .color(t.text_secondary),
                ),
        )
}

fn view_history_action_btn(
    t: DirectionCTheme,
    key: &'static str,
    label: String,
    shortcut: String,
    enabled: bool,
    on_trigger: fn(&mut ShellState),
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(enabled)
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(10.0)
        .radius(6.0)
        .fill(if enabled {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(if enabled {
            t.bg_surface_hover
        } else {
            t.bg_canvas
        })
        .border(
            1.0,
            if enabled {
                t.border_strong
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .justify_between()
        .gap(6.0)
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if enabled {
                tx.instant();
                on_trigger(s);
            }
        })
        .child(
            text(label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(if enabled {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        )
        .child(
            text(shortcut)
                .font(DirectionCTheme::mono_tabular(9.5, 500.0))
                .color(t.text_muted),
        )
}

fn view_undo_redo_bar(s: &ShellState) -> El {
    let t = s.theme;
    let rev_value = s
        .active_mirror
        .as_ref()
        .map(ReadOnlyMirror::revision)
        .unwrap_or(0);
    let mut rev_args = FluentArgs::new();
    rev_args.set("rev", rev_value.to_string());
    let current_rev_label = s.catalog.lookup_args("shell-revision-badge", &rev_args);

    let undo_btn = view_history_action_btn(
        t,
        "time-travel-undo-btn",
        s.catalog.lookup("cmd-edit-undo-title"),
        format_shortcut_display("Mod+Z"),
        s.is_daemon_command_enabled("edit.undo"),
        ShellState::trigger_undo_action,
    );
    let redo_btn = view_history_action_btn(
        t,
        "time-travel-redo-btn",
        s.catalog.lookup("cmd-edit-redo-title"),
        format_shortcut_display("Mod+Shift+Z"),
        s.is_daemon_command_enabled("edit.redo"),
        ShellState::trigger_redo_action,
    );

    row()
        .key("time-travel-undo-redo-bar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .gap(8.0)
        .child(
            el().key("time-travel-current-rev-pill")
                .h(30.0)
                .px(9.0)
                .radius(6.0)
                .fill(t.accent_amber_soft)
                .border(1.0, t.accent_amber.alpha(0.35))
                .center()
                .child(
                    text(current_rev_label)
                        .key("time-travel-current-rev")
                        .font(DirectionCTheme::mono_tabular(11.0, 600.0))
                        .color(t.accent_amber),
                ),
        )
        .child(undo_btn)
        .child(redo_btn)
}

fn view_create_section(s: &ShellState) -> El {
    let t = s.theme;
    let placeholder = s.catalog.lookup("time-travel-label-placeholder");
    let create_btn_label = s.catalog.lookup("time-travel-create-btn");
    let has_project = s.active_mirror.is_some();

    col()
        .key("time-travel-create-section")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .gap(8.0)
        .child(
            el().key("time-travel-input-wrap")
                .w_full()
                .min_w(0.0)
                .h(34.0)
                .px(10.0)
                .radius(7.0)
                .fill(t.bg_input)
                .border(1.0, t.border_subtle)
                .items_center()
                .child(
                    text_input(
                        &s.time_travel_label_input,
                        DirectionCTheme::sans(12.5, 400.0),
                    )
                    .key(TIME_TRAVEL_LABEL_INPUT_KEY)
                    .label(placeholder.clone())
                    .single_line()
                    .w_full()
                    .color(t.text_primary)
                    .placeholder(placeholder, t.text_muted)
                    .on_edit(|s: &mut ShellState| &mut s.time_travel_label_input)
                    .chain_on_input_key(ShellState::handle_time_travel_input_key),
                ),
        )
        .child(
            el().key("time-travel-create-btn")
                .role("button")
                .label(create_btn_label.clone())
                .focusable(has_project)
                .w_full()
                .h(34.0)
                .px(12.0)
                .radius(7.0)
                .fill(if has_project {
                    t.accent_amber
                } else {
                    t.bg_surface_raised
                })
                .hover_fill(if has_project {
                    t.accent_amber_hover
                } else {
                    t.bg_surface_raised
                })
                .center()
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    if has_project {
                        tx.instant();
                        s.trigger_create_time_travel_checkpoint();
                    }
                })
                .child(
                    text(create_btn_label)
                        .truncate()
                        .font(DirectionCTheme::sans(12.5, 600.0))
                        .color(if has_project {
                            t.accent_amber_ink
                        } else {
                            t.text_muted
                        }),
                ),
        )
}

fn view_filter_bar(s: &ShellState) -> El {
    let t = s.theme;
    let (total_count, named_count, auto_count) = s.time_travel.counts();
    let active_filter = s.time_travel.filter();

    let make_filter_btn =
        |filter: SnapshotFilter, key: &'static str, ftl_key: &'static str, count: usize| {
            let is_selected = active_filter == filter;
            let mut args = FluentArgs::new();
            args.set("count", count as i64);
            let label = s.catalog.lookup_args(ftl_key, &args);
            el().key(key)
                .role("button")
                .label(label.clone())
                .focusable(true)
                .focus_selected(is_selected)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(6.0)
                .radius(5.0)
                .fill(if is_selected {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_selected {
                        t.accent_amber.alpha(0.45)
                    } else {
                        t.bg_canvas
                    },
                )
                .center()
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.time_travel.set_filter(filter);
                })
                .child(
                    text(label)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(
                            10.5,
                            if is_selected { 600.0 } else { 500.0 },
                        ))
                        .color(if is_selected {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        }),
                )
        };

    row()
        .key("time-travel-filter-bar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .gap(6.0)
        .child(make_filter_btn(
            SnapshotFilter::All,
            "time-travel-filter-all",
            "time-travel-filter-all",
            total_count,
        ))
        .child(make_filter_btn(
            SnapshotFilter::Named,
            "time-travel-filter-named",
            "time-travel-filter-named",
            named_count,
        ))
        .child(make_filter_btn(
            SnapshotFilter::Auto,
            "time-travel-filter-auto",
            "time-travel-filter-auto",
            auto_count,
        ))
}

fn view_snapshot_card(
    s: &ShellState,
    idx: usize,
    snap: &TimeTravelSnapshot,
    is_selected: bool,
    restore_btn_label: &str,
    restore_tooltip: &str,
) -> El {
    let t = s.theme;
    let row_view = build_snapshot_summary(&s.catalog, snap, s.headless);
    let (kind_bg, kind_border, kind_fg) = match row_view.kind {
        TimeTravelSnapshotKind::Named => (
            t.accent_amber_soft,
            t.accent_amber.alpha(0.4),
            t.accent_amber,
        ),
        TimeTravelSnapshotKind::Auto => (
            t.status_emerald_soft,
            t.status_emerald.alpha(0.4),
            t.status_emerald,
        ),
    };
    let snap_id_select = row_view.snapshot_id.clone();
    let snap_id_restore = row_view.snapshot_id.clone();

    let top_line = row()
        .key(format!("time-travel-row-top-{idx}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key(format!("time-travel-row-badges-{idx}"))
                .items_center()
                .gap(6.0)
                .child(
                    el().key(format!("time-travel-kind-{idx}"))
                        .label(row_view.kind_badge.clone())
                        .px(7.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(kind_bg)
                        .border(1.0, kind_border)
                        .child(
                            text(row_view.kind_badge)
                                .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                                .color(kind_fg),
                        ),
                )
                .child(
                    el().key(format!("time-travel-rev-{idx}"))
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(t.bg_surface_raised)
                        .border(1.0, t.border_subtle)
                        .child(
                            text(row_view.revision_badge)
                                .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                                .color(t.text_secondary),
                        ),
                ),
        )
        .child(
            el().key(format!("time-travel-restore-{idx}"))
                .role("button")
                .label(restore_btn_label.to_string())
                .help(restore_tooltip.to_string())
                .focusable(true)
                .h(24.0)
                .px(9.0)
                .radius(5.0)
                .fill(t.bg_surface_raised)
                .hover_fill(t.accent_amber_soft)
                .border(1.0, t.accent_amber.alpha(0.5))
                .center()
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_restore_time_travel_snapshot(snap_id_restore.clone());
                })
                .child(
                    text(restore_btn_label.to_string())
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(t.accent_amber),
                ),
        );

    let meta_line = row()
        .key(format!("time-travel-meta-{idx}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(row_view.timestamp_display)
                .key(format!("time-travel-time-{idx}"))
                .description(row_view.timestamp_exact.clone())
                .help(row_view.timestamp_exact)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                .color(t.text_muted),
        )
        .child(
            text(row_view.size_summary)
                .font(DirectionCTheme::mono_tabular(10.0, 500.0))
                .color(t.text_secondary),
        );

    col()
        .key(format!("time-travel-row-{idx}"))
        .description(row_view.snapshot_id)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .radius(8.0)
        .fill(if is_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_raised)
        .border(
            1.0,
            if is_selected {
                t.accent_amber.alpha(0.5)
            } else {
                t.border_subtle
            },
        )
        .gap(6.0)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.time_travel.select_snapshot(snap_id_select.clone());
        })
        .child(top_line)
        .child(
            text(row_view.label)
                .key(format!("time-travel-label-{idx}"))
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(12.5, 600.0))
                .color(t.text_primary),
        )
        .child(meta_line)
}

/// Renders the live attached Copy Docs (`docs/*.md`) preview inside the Chat pane's Copy Doc tab
/// so Time Travel Snapshot restores and Undo/Redo update attached Markdown copy live.
pub(crate) fn view_copy_docs_panel(
    catalog: &I18nCatalog,
    theme: DirectionCTheme,
    mirror: &ReadOnlyMirror,
    active_deliverable_badge: El,
) -> El {
    let t = theme;
    let tab_title = catalog.lookup("chat-tab-copy");
    let empty_hint = catalog.lookup("copy-doc-empty-hint");

    let mut docs_list: Vec<(&str, &str, String)> = Vec::new();
    for deliverable in mirror.project().deliverables.values() {
        for doc in &deliverable.copy_docs {
            let content = mirror
                .copy_docs()
                .get(&doc.path)
                .cloned()
                .unwrap_or_default();
            docs_list.push((doc.title.as_str(), doc.path.as_str(), content));
        }
    }

    let header = row()
        .key("slot-copy-doc-active-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(tab_title)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(12.5, 600.0))
                .color(t.text_primary),
        )
        .child(active_deliverable_badge);

    let mut container = col()
        .key("copy-doc-preview-list")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(12.0)
        .radius(9.0)
        .fill(t.bg_surface)
        .border(1.0, t.border_subtle)
        .gap(8.0)
        .child(header);

    if docs_list.is_empty() {
        container = container.child(
            text(empty_hint)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(17.0))
                .color(t.text_secondary),
        );
        return container;
    }

    for (idx, (title, path, body)) in docs_list.into_iter().enumerate() {
        let card = col()
            .key(format!("copy-doc-card-{idx}"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(9.0)
            .radius(7.0)
            .fill(t.bg_canvas)
            .border(1.0, t.border_subtle)
            .gap(4.0)
            .child(
                text(title.to_string())
                    .key(format!("copy-doc-title-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(12.0, 600.0))
                    .color(t.text_primary),
            )
            .child(
                text(path.to_string())
                    .key(format!("copy-doc-path-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                    .color(t.accent_amber),
            )
            .child(
                text(body)
                    .key(format!("copy-doc-body-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(11.5, 400.0).lh(16.5))
                    .color(t.text_secondary),
            );
        container = container.child(card);
    }

    container
}
