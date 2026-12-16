use rune::{El, Key, KeyEvent, Spring, Tx, col, el, row, text, text_input};

use crate::deliverables::{DeliverableCompositionKind, list_project_deliverables};
use crate::i18n::FluentArgs;
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Renders the interactive Left Sidebar Deliverables panel (create static/timed form, full
/// Project Deliverables list with localized static/timed indicators, inline rename, and active
/// switching).
pub(crate) fn view_deliverables_sidebar_panel(s: &ShellState) -> El {
    let t = s.theme;
    let create_placeholder = s.catalog.lookup("deliverables-create-name-placeholder");
    let create_static_label = s.catalog.lookup("deliverables-create-static");
    let create_static_tip = s.catalog.lookup("deliverables-create-static-tooltip");
    let create_timed_label = s.catalog.lookup("deliverables-create-timed");
    let create_timed_tip = s.catalog.lookup("deliverables-create-timed-tooltip");

    let create_input = row()
        .key("deliverables-create-input-box")
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .px(7.0)
        .radius(5.0)
        .fill(t.bg_input)
        .border(1.0, t.border_subtle)
        .items_center()
        .child(
            text_input(
                &s.deliverables_create_input,
                DirectionCTheme::sans(11.5, 400.0),
            )
            .key("deliverables-create-name-input")
            .label(create_placeholder.clone())
            .single_line()
            .w_full()
            .min_w(0.0)
            .color(t.text_primary)
            .placeholder(create_placeholder, t.text_muted)
            .on_edit(|s: &mut ShellState| &mut s.deliverables_create_input)
            .chain_on_submit(|s: &mut ShellState, tx: &mut Tx| {
                s.trigger_create_deliverable(DeliverableCompositionKind::Static);
                tx.instant();
            }),
        );

    let btn_create_static = el()
        .key("btn-deliverable-create-static")
        .role("button")
        .label(create_static_label.clone())
        .help(create_static_tip)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .px(6.0)
        .radius(5.0)
        .fill(t.status_emerald_soft)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.status_emerald.alpha(0.4))
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Static);
            tx.instant();
        })
        .child(
            text(create_static_label)
                .truncate()
                .font(DirectionCTheme::sans(10.5, 600.0))
                .color(t.status_emerald),
        );

    let btn_create_timed = el()
        .key("btn-deliverable-create-timed")
        .role("button")
        .label(create_timed_label.clone())
        .help(create_timed_tip)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .px(6.0)
        .radius(5.0)
        .fill(t.accent_amber_soft)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.accent_amber.alpha(0.4))
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Timed);
            tx.instant();
        })
        .child(
            text(create_timed_label)
                .truncate()
                .font(DirectionCTheme::sans(10.5, 600.0))
                .color(t.accent_amber),
        );

    let create_form = col()
        .key("deliverables-create-form")
        .w_full()
        .min_w(0.0)
        .px(7.0)
        .py(6.0)
        .radius(7.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .gap(5.0)
        .child(create_input)
        .child(
            row()
                .key("deliverables-create-actions")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(5.0)
                .child(btn_create_static)
                .child(btn_create_timed),
        );

    let mut list_col = col()
        .key("deliverables-list")
        .w_full()
        .min_w(0.0)
        .gap(4.0);

    let items = s
        .active_mirror
        .as_ref()
        .map(|m| {
            list_project_deliverables(
                m.project(),
                s.layout.selection().selected_deliverable_id.as_deref(),
            )
        })
        .unwrap_or_default();

    if items.is_empty() {
        let empty_hint = s.catalog.lookup("deliverables-empty-hint");
        list_col = list_col.child(
            el().key("deliverables-empty-state")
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
    } else {
        let rename_btn_label = s.catalog.lookup("deliverables-rename-button");
        let rename_placeholder = s.catalog.lookup("deliverables-rename-placeholder");
        let rename_confirm_label = s.catalog.lookup("deliverables-rename-confirm");
        let rename_cancel_label = s.catalog.lookup("deliverables-rename-cancel");
        let renaming_id = s.deliverables_panel.renaming_id();

        for item in items {
            let deliv_id = item.id.clone();
            let is_active = item.is_active;
            let is_timed = item.kind == DeliverableCompositionKind::Timed;
            let is_renaming = renaming_id == Some(deliv_id.as_str());
            let badge_text = s.catalog.lookup(item.kind.badge_key());

            let mut switch_args = FluentArgs::new();
            switch_args.set("name", item.name.clone());
            let switch_tip = s
                .catalog
                .lookup_args("deliverable-switch-tooltip", &switch_args);

            let mut rename_args = FluentArgs::new();
            rename_args.set("name", item.name.clone());
            let rename_tip = s
                .catalog
                .lookup_args("deliverables-rename-tooltip", &rename_args);

            let click_id = deliv_id.clone();
            let select_btn = row()
                .key(format!("deliverable-item-{deliv_id}"))
                .role("button")
                .label(item.name.clone())
                .help(switch_tip)
                .focusable(true)
                .focus_selected(is_active)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(7.0)
                .radius(5.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_active {
                        t.accent_amber.alpha(0.6)
                    } else {
                        t.border_subtle
                    },
                )
                .items_center()
                .justify_between()
                .gap(5.0)
                .motion(Spring::NONE)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    s.select_deliverable(click_id.clone());
                    tx.instant();
                })
                .child(
                    text(item.name.clone())
                        .key(format!("deliverable-name-{deliv_id}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            11.0,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if is_active {
                            t.text_primary
                        } else {
                            t.text_secondary
                        }),
                )
                .child(
                    el().key(format!("deliverable-kind-badge-{deliv_id}"))
                        .px(5.0)
                        .py(1.5)
                        .radius(4.0)
                        .fill(if is_timed {
                            t.accent_amber_soft
                        } else {
                            t.status_emerald_soft
                        })
                        .child(
                            text(badge_text)
                                .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                                .color(if is_timed {
                                    t.accent_amber
                                } else {
                                    t.status_emerald
                                }),
                        ),
                );

            let rename_target = deliv_id.clone();
            let rename_btn = el()
                .key(format!("btn-deliverable-rename-{deliv_id}"))
                .role("button")
                .label(rename_btn_label.clone())
                .help(rename_tip)
                .focusable(true)
                .h(26.0)
                .px(6.0)
                .radius(5.0)
                .fill(if is_renaming {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_renaming {
                        t.accent_amber.alpha(0.55)
                    } else {
                        t.border_subtle
                    },
                )
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    s.begin_rename_deliverable(rename_target.clone(), tx);
                    tx.instant();
                })
                .child(
                    text(rename_btn_label.clone())
                        .font(DirectionCTheme::sans(10.0, 500.0))
                        .color(if is_renaming {
                            t.accent_amber
                        } else {
                            t.text_secondary
                        }),
                );

            let mut item_group = col()
                .key(format!("deliverable-entry-group-{deliv_id}"))
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .key(format!("deliverable-entry-header-{deliv_id}"))
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(select_btn)
                        .child(rename_btn),
                );

            if is_renaming {
                let rename_input_el = row()
                    .key(format!("deliverable-rename-field-wrap-{deliv_id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(24.0)
                    .px(6.0)
                    .radius(5.0)
                    .fill(t.bg_input)
                    .border(1.0, t.accent_amber.alpha(0.55))
                    .items_center()
                    .child(
                        text_input(
                            &s.deliverables_rename_input,
                            DirectionCTheme::sans(11.0, 400.0),
                        )
                        .key(format!("deliverable-rename-input-{deliv_id}"))
                        .label(rename_placeholder.clone())
                        .single_line()
                        .w_full()
                        .min_w(0.0)
                        .color(t.text_primary)
                        .placeholder(rename_placeholder.clone(), t.text_muted)
                        .on_edit(|s: &mut ShellState| &mut s.deliverables_rename_input)
                        .chain_on_submit(|s: &mut ShellState, tx: &mut Tx| {
                            s.confirm_rename_deliverable();
                            tx.instant();
                        })
                        .chain_on_input_key(|s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx| {
                            if matches!(ev.key, Key::Escape) {
                                s.cancel_rename_deliverable();
                                tx.instant();
                                return true;
                            }
                            false
                        }),
                    );

                let btn_confirm = el()
                    .key(format!("btn-deliverable-rename-confirm-{deliv_id}"))
                    .role("button")
                    .label(rename_confirm_label.clone())
                    .focusable(true)
                    .h(24.0)
                    .px(6.0)
                    .radius(5.0)
                    .fill(t.accent_amber)
                    .hover_fill(t.accent_amber_hover)
                    .center()
                    .motion(Spring::NONE)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        s.confirm_rename_deliverable();
                        tx.instant();
                    })
                    .child(
                        text(rename_confirm_label.clone())
                            .font(DirectionCTheme::sans(10.0, 600.0))
                            .color(t.accent_amber_ink),
                    );

                let btn_cancel = el()
                    .key(format!("btn-deliverable-rename-cancel-{deliv_id}"))
                    .role("button")
                    .label(rename_cancel_label.clone())
                    .focusable(true)
                    .h(24.0)
                    .px(6.0)
                    .radius(5.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .border(1.0, t.border_subtle)
                    .center()
                    .motion(Spring::NONE)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        s.cancel_rename_deliverable();
                        tx.instant();
                    })
                    .child(
                        text(rename_cancel_label.clone())
                            .font(DirectionCTheme::sans(10.0, 500.0))
                            .color(t.text_secondary),
                    );

                item_group = item_group.child(
                    row()
                        .key(format!("deliverable-rename-toolbar-{deliv_id}"))
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(rename_input_el)
                        .child(btn_confirm)
                        .child(btn_cancel),
                );
            }

            list_col = list_col.child(item_group);
        }
    }

    col()
        .key("deliverables-sidebar-panel")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(create_form)
        .child(list_col)
}

/// Renders a compact cross-pane active Deliverable indicator pill (`chat-active-deliverable-badge`
/// or `canvas-active-deliverable-badge`) localized via Fluent `.ftl`.
pub(crate) fn view_active_deliverable_badge(s: &ShellState, element_key: &'static str) -> El {
    let t = s.theme;
    let active = s.active_deliverable_item();

    let (label_text, dot_color, bg_color, border_color, text_color) = match active {
        Some(item) => {
            let kind_label = s.catalog.lookup(item.kind.badge_key());
            let mut args = FluentArgs::new();
            args.set("name", item.name);
            args.set("kind", kind_label);
            let formatted = s.catalog.lookup_args("deliverables-active-indicator", &args);
            match item.kind {
                DeliverableCompositionKind::Timed => (
                    formatted,
                    t.accent_amber,
                    t.accent_amber_soft,
                    t.accent_amber.alpha(0.38),
                    t.accent_amber,
                ),
                DeliverableCompositionKind::Static => (
                    formatted,
                    t.status_emerald,
                    t.status_emerald_soft,
                    t.status_emerald.alpha(0.38),
                    t.status_emerald,
                ),
            }
        }
        None => (
            s.catalog.lookup("deliverables-active-none"),
            t.text_muted,
            t.bg_canvas,
            t.border_subtle,
            t.text_muted,
        ),
    };

    row()
        .key(element_key)
        .label(label_text.clone())
        .max_w(196.0)
        .px(7.0)
        .py(3.0)
        .radius(5.0)
        .fill(bg_color)
        .border(1.0, border_color)
        .items_center()
        .gap(5.0)
        .child(
            el().key(format!("{element_key}-dot"))
                .size(5.0, 5.0)
                .radius(3.0)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(label_text)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                .color(text_color),
        )
}
