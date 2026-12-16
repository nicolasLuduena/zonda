use rune::{El, Spring, Tx, col, el, row, text, text_input};

use crate::i18n::FluentArgs;
use crate::media::{
    MediaStorageBadge, count_linked_media, display_media_path, format_media_size,
    list_project_smart_media, media_item_element_key, media_kind_label_key,
    media_missing_badge_key, media_storage_badge_key, missing_media_reason_key,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Renders the interactive Left Sidebar Smart Media panel: unmistakable Missing Media banner
/// (with Relink Missing Media and Consolidate Into Project controls), Smart Media Import form,
/// Consolidate Into Project shortcut for healthy linked assets, and the live Smart Media list
/// with localized storage mode badges (`Copied` / `Reflinked` / `Linked`).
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
        .gap(6.0);

    // 1. Unmistakable Missing Media banner when any linked/project asset cannot be resolved on disk.
    if !missing_media.is_empty() {
        let banner_title = s.catalog.lookup("media-missing-banner-title");
        let mut count_args = FluentArgs::new();
        count_args.set("count", missing_media.len() as i64);
        let banner_count = s
            .catalog
            .lookup_args("media-missing-banner-count", &count_args);
        let banner_subtitle = s.catalog.lookup("media-missing-banner-subtitle");
        let relink_placeholder = s.catalog.lookup("media-relink-path-placeholder");
        let relink_btn_label = s.catalog.lookup("media-relink-button");
        let relink_btn_tip = s.catalog.lookup("media-relink-tooltip");
        let consolidate_btn_label = s.catalog.lookup("media-consolidate-button");
        let consolidate_btn_tip = s.catalog.lookup("media-consolidate-tooltip");

        let relink_input = row()
            .key("media-relink-input-box")
            .w_full()
            .min_w(0.0)
            .h(26.0)
            .px(7.0)
            .radius(5.0)
            .fill(t.bg_input)
            .border(1.0, t.status_error.alpha(0.45))
            .items_center()
            .child(
                text_input(&s.media_relink_input, DirectionCTheme::mono_tabular(10.5, 400.0))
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
            .h(26.0)
            .px(8.0)
            .radius(5.0)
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
                    .font(DirectionCTheme::sans(10.5, 700.0))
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
            .h(25.0)
            .px(8.0)
            .radius(5.0)
            .fill(t.bg_surface_raised)
            .hover_fill(t.bg_surface_hover)
            .border(1.0, t.status_error.alpha(0.45))
            .center()
            .motion(Spring::NONE)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                s.trigger_consolidate_media();
                tx.instant();
            })
            .child(
                text(consolidate_btn_label)
                    .truncate()
                    .font(DirectionCTheme::sans(10.5, 600.0))
                    .color(t.text_primary),
            );

        let banner = col()
            .key("missing-media-banner")
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(7.0)
            .radius(7.0)
            .fill(t.status_error_soft)
            .border(1.0, t.status_error.alpha(0.70))
            .gap(5.0)
            .child(
                row()
                    .key("missing-media-banner-header")
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(5.0)
                    .child(
                        row()
                            .key("missing-media-banner-title-row")
                            .grow(1.0)
                            .min_w(0.0)
                            .items_center()
                            .gap(5.0)
                            .child(
                                el().key("missing-media-banner-dot")
                                    .size(7.0, 7.0)
                                    .radius(4.0)
                                    .fill(t.status_error)
                                    .a11y_hidden(),
                            )
                            .child(
                                text(banner_title)
                                    .key("missing-media-banner-title")
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate()
                                    .font(DirectionCTheme::sans(11.0, 700.0))
                                    .color(t.status_error),
                            ),
                    )
                    .child(
                        el().key("missing-media-banner-count")
                            .px(5.0)
                            .py(1.5)
                            .radius(4.0)
                            .fill(t.status_error.alpha(0.22))
                            .child(
                                text(banner_count)
                                    .font(DirectionCTheme::mono_tabular(9.0, 700.0))
                                    .color(t.status_error),
                            ),
                    ),
            )
            .child(
                text(banner_subtitle)
                    .key("missing-media-banner-subtitle")
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(10.0, 400.0).lh(13.5))
                    .color(t.text_primary),
            )
            .child(relink_input)
            .child(btn_relink)
            .child(btn_consolidate);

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
        .h(26.0)
        .px(7.0)
        .radius(5.0)
        .fill(t.bg_input)
        .border(1.0, t.border_subtle)
        .items_center()
        .child(
            text_input(&s.media_import_input, DirectionCTheme::mono_tabular(10.5, 400.0))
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
        .h(25.0)
        .px(8.0)
        .radius(5.0)
        .fill(t.status_emerald_soft)
        .hover_fill(t.bg_surface_hover)
        .border(1.0, t.status_emerald.alpha(0.45))
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_import_media();
            tx.instant();
        })
        .child(
            text(import_btn_label)
                .truncate()
                .font(DirectionCTheme::sans(10.5, 600.0))
                .color(t.status_emerald),
        );

    let mut import_form = col()
        .key("smart-media-import-form")
        .w_full()
        .min_w(0.0)
        .px(7.0)
        .py(6.0)
        .radius(7.0)
        .fill(t.bg_canvas)
        .border(1.0, t.border_subtle)
        .gap(5.0)
        .child(import_input)
        .child(btn_import);

    // When all missing media is resolved but external PathReference assets remain, surface a
    // 1-click Consolidate Into Project button directly in the Smart Media toolbar.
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
                .h(25.0)
                .px(8.0)
                .radius(5.0)
                .fill(t.accent_amber_soft)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.accent_amber.alpha(0.45))
                .center()
                .motion(Spring::NONE)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    s.trigger_consolidate_media();
                    tx.instant();
                })
                .child(
                    text(consolidate_label)
                        .truncate()
                        .font(DirectionCTheme::sans(10.5, 600.0))
                        .color(t.accent_amber),
                ),
        );
    }

    panel = panel.child(import_form);

    // 3. Inline localized feedback notice or error banner.
    if let Some(err_msg) = s.smart_media_panel.error() {
        panel = panel.child(
            el().key("media-panel-error")
                .w_full()
                .min_w(0.0)
                .px(7.0)
                .py(5.0)
                .radius(5.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.55))
                .child(
                    text(err_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(10.0, 500.0).lh(13.5))
                        .color(t.status_error),
                ),
        );
    } else if let Some(notice_msg) = s.smart_media_panel.notice() {
        panel = panel.child(
            el().key("media-panel-notice")
                .w_full()
                .min_w(0.0)
                .px(7.0)
                .py(5.0)
                .radius(5.0)
                .fill(t.status_emerald_soft)
                .border(1.0, t.status_emerald.alpha(0.45))
                .child(
                    text(notice_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(10.0, 500.0).lh(13.5))
                        .color(t.status_emerald),
                ),
        );
    }

    // 4. Smart Media assets list with storage mode badges and missing diagnostics.
    let mut list_col = col()
        .key("smart-media-list")
        .w_full()
        .min_w(0.0)
        .gap(5.0);

    if items.is_empty() {
        let empty_hint = s.catalog.lookup("media-empty-hint");
        list_col = list_col.child(
            el().key("smart-media-empty-state")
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
        let missing_item_badge = s.catalog.lookup("media-missing-item-badge");
        for item in items {
            let item_key = media_item_element_key(&item.id);
            let badge_key = media_storage_badge_key(&item.id);
            let missing_key = media_missing_badge_key(&item.id);
            let storage_label = s.catalog.lookup(item.storage_badge.label_key());
            let kind_label = s.catalog.lookup(media_kind_label_key(item.kind));
            let size_label = format_media_size(item.size_bytes);
            let meta_line = if item.width > 0 && item.height > 0 {
                format!("{kind_label} · {}×{} · {size_label}", item.width, item.height)
            } else {
                format!("{kind_label} · {size_label}")
            };
            let path_display = display_media_path(&item.asset_path, item.storage, s.headless);

            let (badge_bg, badge_fg) = match item.storage_badge {
                MediaStorageBadge::Copied => (t.status_emerald_soft, t.status_emerald),
                MediaStorageBadge::Reflinked => (t.bg_surface_raised, t.text_primary),
                MediaStorageBadge::Linked => (t.accent_amber_soft, t.accent_amber),
            };

            let is_missing = item.missing_reason.is_some();
            let card_border = if is_missing {
                t.status_error.alpha(0.65)
            } else {
                t.border_subtle
            };

            let mut meta_row = row()
                .key(format!("media-row-meta-{}", item.id))
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(4.0)
                .child(
                    text(meta_line)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(9.5, 500.0))
                        .color(t.text_muted),
                );

            if let Some(reason) = item.missing_reason {
                let reason_tip = s.catalog.lookup(missing_media_reason_key(reason));
                meta_row = meta_row.child(
                    el().key(missing_key)
                        .help(reason_tip)
                        .px(4.5)
                        .py(1.0)
                        .radius(3.5)
                        .fill(t.status_error_soft)
                        .border(1.0, t.status_error.alpha(0.55))
                        .child(
                            text(missing_item_badge.clone())
                                .font(DirectionCTheme::mono_tabular(8.5, 700.0))
                                .color(t.status_error),
                        ),
                );
            }

            let card = col()
                .key(item_key.clone())
                .w_full()
                .min_w(0.0)
                .px(7.0)
                .py(6.0)
                .radius(6.0)
                .fill(t.bg_canvas)
                .border(1.0, card_border)
                .gap(3.0)
                .child(
                    row()
                        .key(format!("media-row-top-{}", item.id))
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(5.0)
                        .child(
                            text(item.display_name)
                                .key(format!("media-name-{}", item.id))
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(11.0, 600.0))
                                .color(t.text_primary),
                        )
                        .child(
                            el().key(badge_key)
                                .px(5.0)
                                .py(1.5)
                                .radius(4.0)
                                .fill(badge_bg)
                                .child(
                                    text(storage_label)
                                        .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                                        .color(badge_fg),
                                ),
                        ),
                )
                .child(meta_row)
                .child(
                    text(path_display)
                        .key(format!("media-path-{}", item.id))
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(9.0, 400.0))
                        .color(t.text_muted),
                );

            list_col = list_col.child(card);
        }
    }

    panel.child(list_col)
}
