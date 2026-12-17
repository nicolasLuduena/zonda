use rune::{El, Spring, Tx, col, el, row, text, text_input};

use crate::i18n::FluentArgs;
use crate::media::{
    allocate_media_row_keys, count_linked_media, display_media_path, format_media_size,
    list_project_smart_media, media_kind_label_key, missing_media_reason_key,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Renders the interactive Left Sidebar Smart Media panel: the Missing Media banner (with Relink
/// Missing Media and Consolidate Into Project controls), the Smart Media Import form, a
/// Consolidate Into Project shortcut for healthy linked assets, and the live Smart Media list with
/// each asset's localized storage mode (`Copied` / `Reflinked` / `Linked`).
pub(crate) fn view_smart_media_sidebar_panel(s: &ShellState) -> El {
    let t = s.theme;
    let Some(mirror) = s.active_mirror.as_ref() else {
        return col().key("smart-media-sidebar-panel").w_full().min_w(0.0);
    };
    let project = mirror.project();
    let missing_media = mirror.missing_media();
    let items = list_project_smart_media(project, missing_media);
    let linked_count = count_linked_media(project);

    let mut panel = col()
        .key("smart-media-sidebar-panel")
        .w_full()
        .min_w(0.0)
        .gap(12.0);

    // 1. Missing Media banner when any linked/project asset cannot be resolved on disk. Relink is
    //    the one primary action in it.
    if !missing_media.is_empty() {
        let banner_title = s.catalog.lookup("media-missing-banner-title");
        let mut count_args = FluentArgs::new();
        count_args.set("count", missing_media.len() as i64);
        let banner_count = s
            .catalog
            .lookup_args("media-missing-banner-count", &count_args);
        let relink_placeholder = s.catalog.lookup("media-relink-path-placeholder");
        let relink_btn_label = s.catalog.lookup("media-relink-button");
        let relink_btn_tip = s.catalog.lookup("media-relink-tooltip");
        let consolidate_btn_label = s.catalog.lookup("media-consolidate-button");
        let consolidate_btn_tip = s.catalog.lookup("media-consolidate-tooltip");

        let relink_input = row()
            .key("media-relink-input-box")
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .fill(t.bg_input)
            .items_center()
            .child(
                text_input(&s.media_relink_input, DirectionCTheme::mono_tabular(11.0, 400.0))
                    .key("media-relink-path-input")
                    .label(relink_placeholder.clone())
                    .single_line()
                    .w_full()
                    .min_w(0.0)
                    .color(t.text_primary)
                    .placeholder(relink_placeholder, t.text_muted)
                    .on_edit(|s: &mut ShellState| &mut s.media_relink_input)
                    .chain_on_submit(|s: &mut ShellState, tx: &mut Tx| {
                        s.trigger_relink_missing_media();
                        tx.instant();
                    }),
            );

        let btn_relink = el()
            .key("btn-media-relink")
            .role("button")
            .label(relink_btn_label.clone())
            .help(relink_btn_tip)
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .fill(t.accent_amber)
            .hover_fill(t.accent_amber_hover)
            .center()
            .motion(Spring::NONE)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                s.trigger_relink_missing_media();
                tx.instant();
            })
            .child(
                text(relink_btn_label)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 600.0))
                    .color(t.accent_amber_ink),
            );

        let btn_consolidate = el()
            .key("btn-media-consolidate")
            .role("button")
            .label(consolidate_btn_label.clone())
            .help(consolidate_btn_tip)
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .fill(t.bg_surface_raised)
            .hover_fill(t.bg_surface_hover)
            .center()
            .motion(Spring::NONE)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                s.trigger_consolidate_media();
                tx.instant();
            })
            .child(
                text(consolidate_btn_label)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(t.text_primary),
            );

        let banner = col()
            .key("missing-media-banner")
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .fill(t.status_error_soft)
            .border_sides([0.0, 0.0, 0.0, 2.0], t.status_error)
            .gap(8.0)
            .child(
                row()
                    .key("missing-media-banner-header")
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(6.0)
                    .child(
                        text(banner_title)
                            .key("missing-media-banner-title")
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::sans(12.0, 600.0))
                            .color(t.text_primary),
                    )
                    .child(
                        text(banner_count)
                            .key("missing-media-banner-count")
                            .font(DirectionCTheme::sans(11.0, 600.0))
                            .color(t.status_error),
                    ),
            )
            .child(
                col()
                    .key("missing-media-banner-actions")
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(relink_input)
                    .child(btn_relink)
                    .child(btn_consolidate),
            );

        panel = panel.child(banner);
    }

    // 2. Smart Media Import trigger form.
    let import_placeholder = s.catalog.lookup("media-import-path-placeholder");
    let import_btn_label = s.catalog.lookup("media-import-button");
    let import_btn_tip = s.catalog.lookup("media-import-tooltip");

    let import_input = row()
        .key("media-import-input-box")
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .fill(t.bg_input)
        .items_center()
        .child(
            text_input(&s.media_import_input, DirectionCTheme::mono_tabular(11.0, 400.0))
                .key("media-import-path-input")
                .label(import_placeholder.clone())
                .single_line()
                .w_full()
                .min_w(0.0)
                .color(t.text_primary)
                .placeholder(import_placeholder, t.text_muted)
                .on_edit(|s: &mut ShellState| &mut s.media_import_input)
                .chain_on_submit(|s: &mut ShellState, tx: &mut Tx| {
                    s.trigger_import_media();
                    tx.instant();
                }),
        );

    let btn_import = el()
        .key("btn-media-import")
        .role("button")
        .label(import_btn_label.clone())
        .help(import_btn_tip)
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_import_media();
            tx.instant();
        })
        .child(
            text(import_btn_label)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_primary),
        );

    let mut import_form = col()
        .key("smart-media-import-form")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(import_input)
        .child(btn_import);

    // When all missing media is resolved but external PathReference assets remain, offer
    // Consolidate Into Project under the import button as the quieter of the two actions.
    if missing_media.is_empty() && linked_count > 0 {
        let consolidate_label = s.catalog.lookup("media-consolidate-button");
        let consolidate_tip = s.catalog.lookup("media-consolidate-tooltip");
        import_form = import_form.child(
            el().key("btn-media-consolidate-project")
                .role("button")
                .label(consolidate_label.clone())
                .help(consolidate_tip)
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .fill(t.bg_surface)
                .hover_fill(t.bg_surface_hover)
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    s.trigger_consolidate_media();
                    tx.instant();
                })
                .child(
                    text(consolidate_label)
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_secondary),
                ),
        );
    }

    panel = panel.child(import_form);

    // 3. Inline localized feedback: an error banner, or else a notice banner.
    if let Some(err_msg) = s.smart_media_panel.error() {
        panel = panel.child(
            el().key("media-panel-error")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .fill(t.status_error_soft)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.status_error)
                .child(
                    text(err_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_primary),
                ),
        );
    } else if let Some(notice_msg) = s.smart_media_panel.notice() {
        panel = panel.child(
            el().key("media-panel-notice")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .fill(t.status_ok_soft)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.status_ok)
                .child(
                    text(notice_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_primary),
                ),
        );
    }

    // 4. Smart Media assets: name and storage mode, then kind and size (and "Missing" when the
    //    source cannot be resolved), then the path.
    let mut list_col = col()
        .key("smart-media-list")
        .w_full()
        .min_w(0.0)
        .gap(8.0);

    if items.is_empty() {
        let empty_hint = s.catalog.lookup("media-empty-hint");
        list_col = list_col.child(
            el().key("smart-media-empty-state")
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
        let missing_item_badge = s.catalog.lookup("media-missing-item-badge");
        let row_keys = allocate_media_row_keys(&items);
        for (item, keys) in items.into_iter().zip(row_keys) {
            let storage_label = s.catalog.lookup(item.storage_badge.label_key());
            let kind_label = s.catalog.lookup(media_kind_label_key(item.kind));
            let size_label = format_media_size(item.size_bytes);
            let meta_line = if item.width > 0 && item.height > 0 {
                format!("{kind_label} · {}×{} · {size_label}", item.width, item.height)
            } else {
                format!("{kind_label} · {size_label}")
            };
            let path_display = display_media_path(&item.asset_path, item.storage, s.headless);

            let mut meta_row = row()
                .key(keys.row_meta)
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    text(meta_line)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                );

            if let Some(reason) = item.missing_reason {
                let reason_tip = s.catalog.lookup(missing_media_reason_key(reason));
                meta_row = meta_row.child(
                    el().key(keys.missing_badge).help(reason_tip).child(
                        text(missing_item_badge.clone())
                            .font(DirectionCTheme::sans(11.0, 600.0))
                            .color(t.status_error),
                    ),
                );
            }

            let entry = col()
                .key(keys.item)
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .key(keys.row_top)
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(item.display_name)
                                .key(keys.name)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(12.0, 500.0))
                                .color(t.text_primary),
                        )
                        .child(
                            el().key(keys.storage_badge).child(
                                text(storage_label)
                                    .font(DirectionCTheme::sans(11.0, 500.0))
                                    .color(t.text_muted),
                            ),
                        ),
                )
                .child(meta_row)
                .child(
                    text(path_display)
                        .key(keys.path)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                );

            list_col = list_col.child(entry);
        }
    }

    panel.child(list_col)
}
