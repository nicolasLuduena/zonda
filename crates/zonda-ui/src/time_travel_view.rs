use rune::tok::motion;
use rune::{
    Color, El, Key, KeyEvent, ScrollSpec, Spring, TextEdit, Tx, col, el, row, text, text_input,
};

use crate::daemon::{ReadOnlyMirror, TimeTravelSnapshotKind};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::palette::format_shortcut_display;
use crate::theme::DirectionCTheme;
use crate::time_travel::{
    SnapshotFilter, TIME_TRAVEL_LABEL_INPUT_KEY, TimeTravelState, build_snapshot_summary,
};

const DRAWER_WIDTH: f32 = 392.0;

/// Minimal host seam implemented by `ShellState` so `time_travel_view` owns the drawer UI without
/// bloating `shell.rs`.
pub(crate) trait TimeTravelViewHost: Sized + 'static {
    fn tt_catalog(&self) -> &I18nCatalog;
    fn tt_theme(&self) -> DirectionCTheme;
    fn tt_state(&self) -> &TimeTravelState;
    fn tt_label_input(&self) -> &TextEdit;
    fn tt_label_input_mut(&mut self) -> &mut TextEdit;
    fn tt_headless(&self) -> bool;
    fn tt_current_revision(&self) -> Option<u64>;
    fn tt_can_undo(&self) -> bool;
    fn tt_can_redo(&self) -> bool;
    fn tt_has_active_project(&self) -> bool;

    fn tt_close(&mut self);
    fn tt_set_filter(&mut self, filter: SnapshotFilter);
    fn tt_select_snapshot(&mut self, snapshot_id: String);
    fn tt_trigger_create(&mut self);
    fn tt_trigger_restore(&mut self, snapshot_id: String);
    fn tt_trigger_undo(&mut self);
    fn tt_trigger_redo(&mut self);
    fn tt_handle_input_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool;
}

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
pub(crate) fn view_time_travel_drawer<H: TimeTravelViewHost>(s: &H) -> El {
    let t = s.tt_theme();
    let catalog = s.tt_catalog();
    let tt = s.tt_state();
    let headless = s.tt_headless();

    let drawer_title = catalog.lookup("time-travel-drawer-title");
    let drawer_subtitle = catalog.lookup("time-travel-drawer-subtitle");
    let close_label = catalog.lookup("time-travel-close-label");
    let placeholder = catalog.lookup("time-travel-label-placeholder");
    let create_btn_label = catalog.lookup("time-travel-create-btn");
    let restore_btn_label = catalog.lookup("time-travel-restore-btn");
    let restore_tooltip = catalog.lookup("time-travel-restore-tooltip");
    let empty_text = catalog.lookup("time-travel-empty");
    let undo_label = catalog.lookup("cmd-edit-undo-title");
    let redo_label = catalog.lookup("cmd-edit-redo-title");
    let undo_shortcut = format_shortcut_display("Mod+Z");
    let redo_shortcut = format_shortcut_display("Mod+Shift+Z");

    let rev_value = s.tt_current_revision().unwrap_or(0);
    let mut rev_args = FluentArgs::new();
    rev_args.set("rev", rev_value as i64);
    let current_rev_label = catalog.lookup_args("shell-revision-badge", &rev_args);

    let can_undo = s.tt_can_undo();
    let can_redo = s.tt_can_redo();
    let has_project = s.tt_has_active_project();

    let header = row()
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
                    text(drawer_title.clone())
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
                .on_press(|s: &mut H, tx: &mut Tx| {
                    tx.instant();
                    s.tt_close();
                })
                .child(
                    text("×")
                        .font(DirectionCTheme::mono_tabular(14.0, 600.0))
                        .color(t.text_secondary),
                ),
        );

    let undo_btn = row()
        .key("time-travel-undo-btn")
        .role("button")
        .label(undo_label.clone())
        .focusable(can_undo)
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(10.0)
        .radius(6.0)
        .fill(if can_undo {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(if can_undo {
            t.bg_surface_hover
        } else {
            t.bg_canvas
        })
        .border(
            1.0,
            if can_undo {
                t.border_strong
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .justify_between()
        .gap(6.0)
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            if can_undo {
                tx.instant();
                s.tt_trigger_undo();
            }
        })
        .child(
            text(undo_label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(if can_undo {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        )
        .child(
            text(undo_shortcut)
                .font(DirectionCTheme::mono_tabular(9.5, 500.0))
                .color(t.text_muted),
        );

    let redo_btn = row()
        .key("time-travel-redo-btn")
        .role("button")
        .label(redo_label.clone())
        .focusable(can_redo)
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(10.0)
        .radius(6.0)
        .fill(if can_redo {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(if can_redo {
            t.bg_surface_hover
        } else {
            t.bg_canvas
        })
        .border(
            1.0,
            if can_redo {
                t.border_strong
            } else {
                t.border_subtle
            },
        )
        .items_center()
        .justify_between()
        .gap(6.0)
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut H, tx: &mut Tx| {
            if can_redo {
                tx.instant();
                s.tt_trigger_redo();
            }
        })
        .child(
            text(redo_label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(if can_redo {
                    t.text_primary
                } else {
                    t.text_muted
                }),
        )
        .child(
            text(redo_shortcut)
                .font(DirectionCTheme::mono_tabular(9.5, 500.0))
                .color(t.text_muted),
        );

    let undo_redo_bar = row()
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
        .child(redo_btn);

    let create_section = col()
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
                    text_input(s.tt_label_input(), DirectionCTheme::sans(12.5, 400.0))
                        .key(TIME_TRAVEL_LABEL_INPUT_KEY)
                        .label(placeholder.clone())
                        .single_line()
                        .w_full()
                        .color(t.text_primary)
                        .placeholder(placeholder, t.text_muted)
                        .on_edit(|s: &mut H| s.tt_label_input_mut())
                        .chain_on_input_key(|s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
                            s.tt_handle_input_key(ev, tx)
                        }),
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
                .on_press(move |s: &mut H, tx: &mut Tx| {
                    if has_project {
                        tx.instant();
                        s.tt_trigger_create();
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
        );

    let (total_count, named_count, auto_count) = tt.counts();
    let active_filter = tt.filter();
    let make_filter_btn = |filter: SnapshotFilter, key: &'static str, ftl_key: &'static str, count: usize| {
        let is_selected = active_filter == filter;
        let mut args = FluentArgs::new();
        args.set("count", count as i64);
        let label = catalog.lookup_args(ftl_key, &args);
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
            .on_press(move |s: &mut H, tx: &mut Tx| {
                tx.instant();
                s.tt_set_filter(filter);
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

    let filter_bar = row()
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
        ));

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

    if let Some(notice) = tt.notice() {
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

    let visible = tt.visible_snapshots();
    if visible.is_empty() {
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
        let selected_id = tt.selected_snapshot_id();
        for (idx, snap) in visible.iter().enumerate() {
            let row_view = build_snapshot_summary(catalog, snap, headless);
            let is_selected = selected_id == Some(snap.snapshot_id.as_str());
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
                                    text(row_view.kind_badge.clone())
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
                                    text(row_view.revision_badge.clone())
                                        .font(DirectionCTheme::mono_tabular(9.5, 600.0))
                                        .color(t.text_secondary),
                                ),
                        ),
                )
                .child(
                    el().key(format!("time-travel-restore-{idx}"))
                        .role("button")
                        .label(restore_btn_label.clone())
                        .help(restore_tooltip.clone())
                        .focusable(true)
                        .h(24.0)
                        .px(9.0)
                        .radius(5.0)
                        .fill(t.bg_surface_raised)
                        .hover_fill(t.accent_amber_soft)
                        .border(1.0, t.accent_amber.alpha(0.5))
                        .center()
                        .motion(motion::SNAPPY)
                        .on_press(move |s: &mut H, tx: &mut Tx| {
                            tx.instant();
                            s.tt_trigger_restore(snap_id_restore.clone());
                        })
                        .child(
                            text(restore_btn_label.clone())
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

            let card = col()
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
                .on_press(move |s: &mut H, tx: &mut Tx| {
                    tx.instant();
                    s.tt_select_snapshot(snap_id_select.clone());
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
                .child(meta_line);

            list_col = list_col.child(card);
        }
    }

    let drawer = col()
        .key("time-travel-drawer")
        .role("dialog")
        .label(drawer_title)
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_strong)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut H| {})
        .child(header)
        .child(undo_redo_bar)
        .child(create_section)
        .child(filter_bar)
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
        .on_press(|s: &mut H, tx: &mut Tx| {
            tx.instant();
            s.tt_close();
        })
        .child(drawer)
}

/// Renders the live attached Copy Docs (`docs/*.md`) preview inside the Chat pane's Copy Doc tab
/// so Time Travel Snapshot restores and Undo/Redo update attached Markdown copy live.
pub(crate) fn view_copy_docs_panel(
    catalog: &I18nCatalog,
    theme: DirectionCTheme,
    mirror: &ReadOnlyMirror,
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
        .child(
            text(tab_title)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(12.5, 600.0))
                .color(t.text_primary),
        );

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
