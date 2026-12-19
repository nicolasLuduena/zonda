use rune::{Color, El, Key, KeyEvent, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{Button, CalloutVariant, ControlSize, ListRow, ScrollBar, TextInput};

use crate::daemon::{ReadOnlyMirror, TimeTravelSnapshot, TimeTravelSnapshotKind};
use crate::i18n::FluentArgs;
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_scroll_bar_style, zonda_selectable,
};
use crate::palette::format_shortcut_display;
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;
use crate::time_travel::{SnapshotFilter, TIME_TRAVEL_LABEL_INPUT_KEY, build_snapshot_summary};

const DRAWER_WIDTH: f32 = 392.0;

fn ellipsize_button(button: Button, label: String, color: Option<Color>) -> Button {
    button.label_with(move |font, ink| {
        text(label)
            .min_w(0.0)
            .truncate()
            .font(font)
            .color(match color {
                Some(color) => color,
                None => ink,
            })
    })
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

/// Renders the right-docked Time Travel Snapshot drawer over a backdrop scrim.
///
/// The drawer panel is `bg_surface`, so quiet controls and unselected rows inside it are filled
/// with `bg_surface`.
pub(crate) fn view_time_travel_drawer(s: &ShellState, overlays: &mut Vec<El>) -> El {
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
        .pt(8.0)
        .pb(12.0)
        .gap(4.0);

    if let Some(err_msg) = s.time_travel.error() {
        list_col = list_col.child(zonda_callout_banner(
            "time-travel-error-banner",
            CalloutVariant::Danger,
            err_msg.to_string(),
            &s.kit,
        ));
    } else if let Some(notice) = s.time_travel.notice() {
        list_col = list_col.child(zonda_callout_banner(
            "time-travel-notice",
            CalloutVariant::Success,
            notice.to_string(),
            &s.kit,
        ));
    }

    let visible = s.time_travel.visible_snapshots();
    if visible.is_empty() {
        let empty_text = s.catalog.lookup("time-travel-empty");
        list_col = list_col.child(
            text(empty_text)
                .key("time-travel-empty")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    } else {
        let restore_btn_label = s.catalog.lookup("time-travel-restore-btn");
        let restore_tooltip = s.catalog.lookup("time-travel-restore-tooltip");
        let selected_id = s.time_travel.selected_snapshot_id();
        let visible_limit = s.time_travel.visible_limit();
        for (idx, snap) in visible.iter().take(visible_limit).enumerate() {
            let is_selected = selected_id == Some(snap.snapshot_id.as_str());
            let card_key = (
                idx,
                snap.snapshot_id.as_str(),
                snap.kind,
                snap.revision,
                snap.label.as_str(),
                snap.uncompressed_bytes,
                snap.compressed_bytes,
                snap.created_at.as_str(),
                is_selected,
                s.catalog.resolved_locale(),
                s.headless,
            );
            list_col = list_col.child(rune::memo(
                format!("time-travel-row-{idx}"),
                card_key,
                || {
                    view_snapshot_card(
                        s,
                        idx,
                        snap,
                        is_selected,
                        &restore_btn_label,
                        &restore_tooltip,
                    )
                },
            ));
        }
        let remaining = visible.len().saturating_sub(visible_limit);
        if remaining > 0 {
            let mut more_args = FluentArgs::new();
            more_args.set("count", remaining as i64);
            let show_more_label = s.catalog.lookup_args("time-travel-show-more", &more_args);
            let show_more_btn = ellipsize_button(
                zonda_button_secondary(show_more_label.clone(), &s.kit),
                show_more_label,
                None,
            )
            .control_size(ControlSize::Large)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.time_travel.show_more();
            })
            .build(&s.kit)
            .key("time-travel-show-more-btn")
            .w_full()
            .min_w(0.0);
            list_col = list_col.child(show_more_btn);
        }
    }
    let list_col = list_col.scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t));

    let locale = s.catalog.resolved_locale();
    let header_el = rune::memo("time-travel-header", locale, || {
        view_drawer_header(s, drawer_title.clone())
    });
    let create_key = (
        &s.time_travel_label_input,
        s.active_mirror.is_some(),
        locale,
    );
    let create_el = rune::memo("time-travel-create-section", create_key, || {
        view_create_section(s)
    });
    let filter_key = (
        s.time_travel.filter(),
        s.time_travel.snapshots().len(),
        s.time_travel
            .snapshots()
            .iter()
            .filter(|snap| snap.kind == TimeTravelSnapshotKind::Named)
            .count(),
        locale,
    );
    let filter_el = rune::memo("time-travel-filter-bar", filter_key, || {
        view_filter_bar(s)
    });

    let drawer = col()
        .key("time-travel-drawer")
        .role("dialog")
        .label(drawer_title)
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut ShellState| {})
        .child(header_el)
        .child(view_undo_redo_bar(s))
        .child(create_el)
        .child(filter_el)
        .child(list_col);

    let overlay = row()
        .key("time-travel-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(t.bg_canvas.alpha(0.56))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.time_travel.close();
        })
        .child(drawer);
    overlays.push(overlay);
    el().size(0.0, 0.0).a11y_hidden()
}

fn view_drawer_header(s: &ShellState, drawer_title: String) -> El {
    let t = s.theme;
    let close_label = s.catalog.lookup("time-travel-close-label");
    let close_btn = zonda_button_quiet(close_label.clone(), &s.kit)
        .control_size(ControlSize::Large)
        .label_with(move |_font, _ink| {
            text("×")
                .font(DirectionCTheme::sans(14.0, 500.0))
                .color(t.text_secondary)
        })
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.time_travel.close();
        })
        .build(&s.kit)
        .key("time-travel-close-btn");

    row()
        .key("time-travel-header")
        .w_full()
        .min_w(0.0)
        .pl(16.0)
        .pr(10.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(drawer_title)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(13.0, 600.0))
                .color(t.text_primary),
        )
        .child(close_btn)
}

fn view_history_action_btn(
    s: &ShellState,
    key: &'static str,
    label: String,
    shortcut: String,
    enabled: bool,
    on_trigger: fn(&mut ShellState),
) -> El {
    let t = s.theme;
    let visible_label = label.clone();
    let visible_shortcut = shortcut.clone();
    zonda_button_secondary(label, &s.kit)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .skin_with(move |mut skin| {
            if !enabled {
                skin.fill = t.bg_surface;
                skin.hover = t.bg_surface;
                skin.pressed = t.bg_surface;
                skin.disabled_opacity = 1.0;
            }
            skin
        })
        .label_with(move |_font, _ink| {
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    text(visible_label)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(if enabled {
                            t.text_primary
                        } else {
                            t.text_muted
                        }),
                )
                .child(
                    text(visible_shortcut)
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                )
        })
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if enabled {
                tx.instant();
                on_trigger(s);
            }
        })
        .build(&s.kit)
        .key(key)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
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
        s,
        "time-travel-undo-btn",
        s.catalog.lookup("cmd-edit-undo-title"),
        format_shortcut_display("Mod+Z"),
        s.is_daemon_command_enabled("edit.undo"),
        ShellState::trigger_undo_action,
    );
    let redo_btn = view_history_action_btn(
        s,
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
        .pt(12.0)
        .items_center()
        .gap(4.0)
        .child(
            text(current_rev_label)
                .key("time-travel-current-rev")
                .pr(8.0)
                .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                .color(t.text_secondary),
        )
        .child(undo_btn)
        .child(redo_btn)
}

fn view_create_section(s: &ShellState) -> El {
    let t = s.theme;
    let placeholder = s.catalog.lookup("time-travel-label-placeholder");
    let create_btn_label = s.catalog.lookup("time-travel-create-btn");
    let has_project = s.active_mirror.is_some();

    let input = TextInput::new(&s.time_travel_label_input)
        .label(placeholder.clone())
        .placeholder(placeholder)
        .text_style(DirectionCTheme::sans(12.0, 400.0))
        .height(28.0)
        .width(None)
        .plain()
        .on_edit(|s: &mut ShellState| &mut s.time_travel_label_input)
        .on_key(|s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx| {
            s.handle_time_travel_input_key(ev, tx)
        })
        .build(&s.kit)
        .key(TIME_TRAVEL_LABEL_INPUT_KEY);

    let base = if has_project {
        zonda_button_primary(create_btn_label.clone(), &s.kit)
    } else {
        zonda_button_quiet(create_btn_label.clone(), &s.kit).disabled(true)
    };
    let create_ink = if has_project {
        t.accent_amber_ink
    } else {
        t.text_muted
    };
    let create_btn = ellipsize_button(base, create_btn_label, Some(create_ink))
        .control_size(ControlSize::Large)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if has_project {
                tx.instant();
                s.trigger_create_time_travel_checkpoint();
            }
        })
        .build(&s.kit)
        .key("time-travel-create-btn");

    row()
        .key("time-travel-create-section")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .gap(4.0)
        .child(
            row()
                .key("time-travel-input-wrap")
                .grow(1.0)
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .fill(t.bg_input)
                .items_center()
                .child(input),
        )
        .child(create_btn)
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
            let base = if is_selected {
                zonda_button_secondary(label.clone(), &s.kit)
            } else {
                zonda_button_quiet(label.clone(), &s.kit)
            };
            let ink = if is_selected {
                t.accent_amber
            } else {
                t.text_secondary
            };
            ellipsize_button(base, label, Some(ink))
                .control_size(ControlSize::Regular)
                .pressed(is_selected)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.time_travel.set_filter(filter);
                })
                .build(&s.kit)
                .key(key)
                .min_w(0.0)
        };

    row()
        .key("time-travel-filter-bar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .pt(12.0)
        .items_center()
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

/// One snapshot as a two-line list row: its label and the Restore action, then kind, revision,
/// time and size as plain text.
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
    // A named checkpoint carries words a person wrote; an automatic one does not.
    let kind_fg = match row_view.kind {
        TimeTravelSnapshotKind::Named => t.accent_blush,
        TimeTravelSnapshotKind::Auto => t.text_secondary,
    };
    let snapshot_label = row_view.label.clone();
    let snap_id_select = row_view.snapshot_id.clone();
    let snap_id_restore = row_view.snapshot_id.clone();

    let restore_btn = ellipsize_button(
        zonda_button_secondary(restore_btn_label.to_string(), &s.kit),
        restore_btn_label.to_string(),
        None,
    )
    .control_size(ControlSize::Regular)
    .help(restore_tooltip.to_string())
    .on_press(move |s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.trigger_restore_time_travel_snapshot(snap_id_restore.clone());
    })
    .build(&s.kit)
    .key(format!("time-travel-restore-{idx}"));

    let top_line = row()
        .key(format!("time-travel-row-top-{idx}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(zonda_selectable(
            text(row_view.label)
                .key(format!("time-travel-label-{idx}"))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    12.5,
                    if is_selected { 600.0 } else { 500.0 },
                ))
                .color(t.text_primary),
            &s.kit,
        ));

    let meta_line = row()
        .key(format!("time-travel-meta-{idx}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key(format!("time-travel-row-badges-{idx}"))
                .items_center()
                .gap(8.0)
                .child(
                    el().key(format!("time-travel-kind-{idx}"))
                        .label(row_view.kind_badge.clone())
                        .child(zonda_selectable(
                            text(row_view.kind_badge)
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(kind_fg),
                            &s.kit,
                        )),
                )
                .child(
                    el().key(format!("time-travel-rev-{idx}")).child(zonda_selectable(
                        text(row_view.revision_badge)
                            .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                            .color(t.text_muted),
                        &s.kit,
                    )),
                ),
        )
        .child(zonda_selectable(
            text(row_view.timestamp_display)
                .key(format!("time-travel-time-{idx}"))
                .description(row_view.timestamp_exact.clone())
                .help(row_view.timestamp_exact)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                .color(t.text_muted),
            &s.kit,
        ))
        .child(zonda_selectable(
            text(row_view.size_summary)
                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                .color(t.text_muted),
            &s.kit,
        ));

    let content = col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .selection_group(true)
        .child(top_line)
        .child(meta_line);

    ListRow::new(snapshot_label)
        .key(format!("time-travel-row-{idx}"))
        .control_size(ControlSize::Regular)
        .selected(is_selected)
        .title_with(move |_font, _ink| content)
        .trailing(restore_btn)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.time_travel.select_snapshot(snap_id_select.clone());
        })
        .build(&s.kit)
        .fill(if is_selected {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .description(row_view.snapshot_id)
}
