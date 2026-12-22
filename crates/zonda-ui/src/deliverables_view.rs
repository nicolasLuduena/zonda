use rune::{El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit_core::{ControlSize, ListRow, TextInput};

use crate::copy_doc_editor::unsaved_mark;
use crate::deliverables::{DeliverableCompositionKind, list_project_deliverables};
use crate::i18n::FluentArgs;
use crate::kit::{zonda_button_primary, zonda_button_quiet, zonda_button_secondary};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Renders the interactive Left Sidebar Deliverables panel (create static/timed form, full
/// Project Deliverables list with localized static/timed indicators, inline rename, and active
/// switching).
pub(crate) fn view_deliverables_sidebar_panel(s: &ShellState, _overlays: &mut Vec<El>) -> El {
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
        .fill(t.bg_input)
        .items_center()
        .child(
            TextInput::new(&s.deliverables_create_input)
                .label(create_placeholder.clone())
                .placeholder(create_placeholder)
                .text_style(DirectionCTheme::sans(11.5, 400.0))
                .width(None)
                .plain()
                .on_edit(|s: &mut ShellState| &mut s.deliverables_create_input)
                .on_submit(|s: &mut ShellState, tx: &mut Tx| {
                    s.trigger_create_deliverable(DeliverableCompositionKind::Static);
                    tx.instant();
                })
                .build(&s.kit)
                .key("deliverables-create-name-input"),
        );

    let static_visible_label = create_static_label.clone();
    let btn_create_static = zonda_button_secondary(create_static_label, &s.kit)
        .control_size(ControlSize::Large)
        .help(create_static_tip)
        .label_with(move |_font, _ink| {
            text(static_visible_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(t.status_ok)
        })
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Static);
            tx.instant();
        })
        .build(&s.kit)
        .key("btn-deliverable-create-static")
        .grow(1.0)
        .shrink()
        .min_w(0.0);

    let timed_visible_label = create_timed_label.clone();
    let btn_create_timed = zonda_button_secondary(create_timed_label, &s.kit)
        .control_size(ControlSize::Large)
        .help(create_timed_tip)
        .label_with(move |_font, _ink| {
            text(timed_visible_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 600.0))
                .color(t.accent_rose)
        })
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_create_deliverable(DeliverableCompositionKind::Timed);
            tx.instant();
        })
        .build(&s.kit)
        .key("btn-deliverable-create-timed")
        .grow(1.0)
        .shrink()
        .min_w(0.0);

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

    let mut list_col = col().key("deliverables-list").w_full().min_w(0.0);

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
            let name_for_title = item.name.clone();
            let name_key = format!("deliverable-name-{deliv_id}");
            let badge_key = format!("deliverable-kind-badge-{deliv_id}");
            let kind_color = if is_timed { t.accent_rose } else { t.status_ok };
            let selection_color = s.kit.selection();
            let unsaved = s
                .copy_doc_editor
                .deliverable_has_kept_draft(&deliv_id)
                .then(|| unsaved_mark(s, format!("deliverable-unsaved-{deliv_id}")));
            let select_row = ListRow::new(item.name.clone())
                .key(format!("deliverable-item-{deliv_id}"))
                .control_size(ControlSize::Small)
                .selected(is_active)
                .title_with(move |_font, _ink| {
                    let head = row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(name_for_title)
                                .key(name_key)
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
                                })
                                .selectable(true)
                                .selection_color(selection_color),
                        )
                        .child(
                            el().key(badge_key).shrink().min_w(0.0).child(
                                text(badge_text)
                                    .min_w(0.0)
                                    .truncate()
                                    .font(DirectionCTheme::sans(11.0, 500.0))
                                    .color(kind_color),
                            ),
                        );
                    col().w_full().min_w(0.0).gap(1.0).child(head).children(unsaved)
                })
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    s.choose_deliverable(click_id.clone());
                    tx.instant();
                })
                .build(&s.kit)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_surface
                })
                .help(switch_tip);

            let rename_target = deliv_id.clone();
            let rename_visible_label = rename_btn_label.clone();
            let rename_btn = zonda_button_quiet(rename_btn_label.clone(), &s.kit)
                .control_size(ControlSize::Regular)
                .help(rename_tip)
                .skin_with(move |mut skin| {
                    if is_renaming {
                        skin.fill = t.bg_surface_raised;
                        skin.ink = t.accent_amber;
                        skin.icon = t.accent_amber;
                    }
                    skin
                })
                .label_with(move |font, ink| {
                    text(rename_visible_label)
                        .min_w(0.0)
                        .truncate()
                        .font(font)
                        .color(ink)
                })
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    s.begin_rename_deliverable(rename_target.clone(), tx);
                    tx.instant();
                })
                .build(&s.kit)
                .key(format!("btn-deliverable-rename-{deliv_id}"))
                .shrink()
                .min_w(0.0);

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
                        .child(col().grow(1.0).shrink().min_w(0.0).child(select_row))
                        .child(rename_btn),
                );

            if is_renaming {
                let rename_input = TextInput::new(&s.deliverables_rename_input)
                    .label(rename_placeholder.clone())
                    .placeholder(rename_placeholder.clone())
                    .text_style(DirectionCTheme::sans(11.0, 400.0))
                    .height(26.0)
                    .width(None)
                    .plain()
                    .on_edit(|s: &mut ShellState| &mut s.deliverables_rename_input)
                    .on_submit(|s: &mut ShellState, tx: &mut Tx| {
                        s.confirm_rename_deliverable();
                        tx.instant();
                    })
                    .on_key(|s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx| {
                        if matches!(ev.key, Key::Escape) {
                            s.cancel_rename_deliverable();
                            tx.instant();
                            return true;
                        }
                        false
                    })
                    .build(&s.kit)
                    .key(format!("deliverable-rename-input-{deliv_id}"));

                let rename_input_el = row()
                    .key(format!("deliverable-rename-field-wrap-{deliv_id}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(26.0)
                    .fill(t.bg_input)
                    .items_center()
                    .child(rename_input);

                let confirm_visible_label = rename_confirm_label.clone();
                let btn_confirm = zonda_button_primary(rename_confirm_label.clone(), &s.kit)
                    .control_size(ControlSize::Regular)
                    .label_with(move |font, ink| {
                        text(confirm_visible_label)
                            .min_w(0.0)
                            .truncate()
                            .font(font)
                            .color(ink)
                    })
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        s.confirm_rename_deliverable();
                        tx.instant();
                    })
                    .build(&s.kit)
                    .key(format!("btn-deliverable-rename-confirm-{deliv_id}"))
                    .shrink()
                    .min_w(0.0);

                let cancel_visible_label = rename_cancel_label.clone();
                let btn_cancel = zonda_button_secondary(rename_cancel_label.clone(), &s.kit)
                    .control_size(ControlSize::Regular)
                    .label_with(move |font, ink| {
                        text(cancel_visible_label)
                            .min_w(0.0)
                            .truncate()
                            .font(font)
                            .color(ink)
                    })
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        s.cancel_rename_deliverable();
                        tx.instant();
                    })
                    .build(&s.kit)
                    .key(format!("btn-deliverable-rename-cancel-{deliv_id}"))
                    .shrink()
                    .min_w(0.0);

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
pub(crate) fn view_active_deliverable_badge(
    s: &ShellState,
    element_key: &'static str,
) -> Option<El> {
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
    let a11y_label = s
        .catalog
        .lookup_args("deliverables-active-indicator", &args);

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
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(kind_color),
            ),
    )
}
