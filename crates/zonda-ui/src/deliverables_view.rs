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
        .h(28.0)
        .px(8.0)
        .fill(t.bg_input)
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
        .h(28.0)
        .px(6.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Static);
            tx.instant();
        })
        .child(
            text(create_static_label)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(t.status_ok),
        );

    let btn_create_timed = el()
        .key("btn-deliverable-create-timed")
        .role("button")
        .label(create_timed_label.clone())
        .help(create_timed_tip)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(6.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Timed);
            tx.instant();
        })
        .child(
            text(create_timed_label)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(t.accent_rose),
        );

    let create_form = col()
        .key("deliverables-create-form")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(create_input)
        .child(
            row()
                .key("deliverables-create-actions")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(btn_create_static)
                .child(btn_create_timed),
        );

    let mut list_col = col()
        .key("deliverables-list")
        .w_full()
        .min_w(0.0);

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
                .child(
                    text(empty_hint)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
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
                .h(28.0)
                .px(8.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_surface
                })
                .hover_fill(t.bg_surface_hover)
                .border_sides(
                    [0.0, 0.0, 0.0, 2.0],
                    if is_active {
                        t.accent_amber
                    } else {
                        t.bg_surface
                    },
                )
                .items_center()
                .justify_between()
                .gap(6.0)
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
                            12.0,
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
                        .child(
                            text(badge_text)
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(if is_timed {
                                    t.accent_rose
                                } else {
                                    t.status_ok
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
                .h(28.0)
                .px(6.0)
                .fill(if is_renaming {
                    t.bg_surface_raised
                } else {
                    t.bg_surface
                })
                .hover_fill(t.bg_surface_hover)
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    s.begin_rename_deliverable(rename_target.clone(), tx);
                    tx.instant();
                })
                .child(
                    text(rename_btn_label.clone())
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(if is_renaming {
                            t.accent_amber
                        } else {
                            t.text_muted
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
                        .child(select_btn)
                        .child(rename_btn),
                );

            if is_renaming {
                let rename_input_el = row()
                    .key(format!("deliverable-rename-field-wrap-{deliv_id}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(26.0)
                    .px(8.0)
                    .fill(t.bg_input)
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
                    .h(26.0)
                    .px(8.0)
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
                    .h(26.0)
                    .px(8.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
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
        .gap(8.0)
        .child(create_form)
        .child(list_col)
}

/// Names the active Deliverable in a pane header (`chat-active-deliverable-badge` or
/// `canvas-active-deliverable-badge`): its name, then its kind in the kind's color. Renders
/// nothing while no Deliverable is active, because there is nothing to name.
pub(crate) fn view_active_deliverable_badge(s: &ShellState, element_key: &'static str) -> Option<El> {
    let t = s.theme;
    let item = s.active_deliverable_item()?;
    let kind_label = s.catalog.lookup(item.kind.badge_key());
    let kind_color = match item.kind {
        DeliverableCompositionKind::Timed => t.accent_rose,
        DeliverableCompositionKind::Static => t.status_ok,
    };
    let mut args = FluentArgs::new();
    args.set("name", item.name.clone());
    args.set("kind", kind_label.clone());
    let a11y_label = s.catalog.lookup_args("deliverables-active-indicator", &args);

    Some(
        row()
            .key(element_key)
            .label(a11y_label)
            .min_w(0.0)
            .max_w(260.0)
            .shrink()
            .items_center()
            .gap(6.0)
            .child(
                text(item.name)
                    .min_w(0.0)
                    .shrink()
                    .truncate()
                    .font(DirectionCTheme::sans(12.0, 600.0))
                    .color(t.text_primary),
            )
            .child(
                text(kind_label)
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(kind_color),
            ),
    )
}
