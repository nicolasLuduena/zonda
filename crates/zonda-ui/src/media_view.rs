use rune::{El, FileDialogOptions, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit_core::{Button, CalloutVariant, ControlSize, ListRow, ScrollBar, TextInput};
use zonda_doc::{FontUsage, MediaKind};
use zonda_render::{ProjectFonts, loaded_font};

use crate::i18n::FluentArgs;
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_scroll_bar_style, zonda_selectable,
};
use crate::media::{
    allocate_media_row_keys, count_linked_media, display_media_path, font_problem_key,
    format_media_size,
    list_project_smart_media, media_kind_label_key, missing_media_reason_key,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

fn ellipsize_button(button: Button, label: String) -> Button {
    button.label_with(move |font, ink| {
        text(label)
            .min_w(0.0)
            .truncate()
            .font(font)
            .color(ink)
    })
}

/// Renders the interactive Left Sidebar Smart Media panel: the Missing Media banner (with Relink
/// Missing Media and Consolidate Into Project controls), the Smart Media Import form, a
/// Consolidate Into Project shortcut for healthy linked assets, and the live Smart Media list with
/// each asset's localized storage mode (`Copied` / `Reflinked` / `Linked`).
pub(crate) fn view_smart_media_sidebar_panel(
    s: &ShellState,
    _overlays: &mut Vec<El>,
) -> El {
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

        // The kit field fill is the sidebar surface; the plain field keeps the bg_input well the
        // style guide asks for while sharing the row's fill.
        let relink_input = TextInput::new(&s.media_relink_input)
            .label(relink_placeholder.clone())
            .placeholder(relink_placeholder)
            .text_style(DirectionCTheme::mono_tabular(11.0, 400.0))
            .height(28.0)
            .width(None)
            .plain()
            .on_edit(|s: &mut ShellState| &mut s.media_relink_input)
            .on_submit(|s: &mut ShellState, tx: &mut Tx| {
                s.trigger_relink_missing_media();
                tx.instant();
            })
            .build(&s.kit)
            .key("media-relink-path-input");

        let relink_input_box = row()
            .key("media-relink-input-box")
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .fill(t.bg_input)
            .items_center()
            .child(relink_input);

        let btn_relink = ellipsize_button(
            zonda_button_primary(relink_btn_label.clone(), &s.kit)
                .control_size(ControlSize::Large),
            relink_btn_label,
        )
        .help(relink_btn_tip)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_relink_missing_media();
            tx.instant();
        })
        .build(&s.kit)
        .key("btn-media-relink")
        .w_full()
        .min_w(0.0);

        let btn_consolidate = ellipsize_button(
            zonda_button_secondary(consolidate_btn_label.clone(), &s.kit)
                .control_size(ControlSize::Large),
            consolidate_btn_label,
        )
        .help(consolidate_btn_tip)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_consolidate_media();
            tx.instant();
        })
        .build(&s.kit)
        .key("btn-media-consolidate")
        .w_full()
        .min_w(0.0);

        let banner = col()
            .key("missing-media-banner")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .fill(t.status_error_soft)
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
                    .child(relink_input_box)
                    .child(btn_relink)
                    .child(btn_consolidate),
            );

        panel = panel.child(banner);
    }

    // 2. Smart Media Import trigger form.
    let import_placeholder = s.catalog.lookup("media-import-path-placeholder");
    let import_btn_label = s.catalog.lookup("media-import-button");
    let import_btn_tip = s.catalog.lookup("media-import-tooltip");
    let browse_btn_label = s.catalog.lookup("media-browse-button");

    let import_input = TextInput::new(&s.media_import_input)
        .label(import_placeholder.clone())
        .placeholder(import_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.0, 400.0))
        .height(28.0)
        .width(None)
        .plain()
        .on_edit(|s: &mut ShellState| &mut s.media_import_input)
        .on_submit(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_import_media();
            tx.instant();
        })
        .build(&s.kit)
        .key("media-import-path-input");

    let import_input_box = row()
        .key("media-import-input-box")
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .fill(t.bg_input)
        .items_center()
        .child(import_input);

    let btn_browse = ellipsize_button(
        zonda_button_secondary(browse_btn_label.clone(), &s.kit)
            .control_size(ControlSize::Large),
        browse_btn_label,
    )
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        let options = FileDialogOptions {
            title: s.catalog.lookup("media-import-button"),
            ..FileDialogOptions::new()
        };
        tx.open_files(options, |s: &mut ShellState, result, _tx| {
            if let Ok(Some(paths)) = result
                && let Some(path) = paths.first()
            {
                s.smart_media_panel.set_error(None);
                s.smart_media_panel.set_notice(None);
                s.media_import_input = TextEdit::default();
                s.media_import_input.text = path.to_string_lossy().into_owned();
            }
        });
    })
    .build(&s.kit)
    .key("btn-media-browse")
    .shrink();

    let import_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(import_input_box)
        .child(btn_browse);

    let btn_import = ellipsize_button(
        zonda_button_secondary(import_btn_label.clone(), &s.kit)
            .control_size(ControlSize::Large),
        import_btn_label,
    )
    .help(import_btn_tip)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        s.trigger_import_media();
        tx.instant();
    })
    .build(&s.kit)
    .key("btn-media-import")
    .w_full()
    .min_w(0.0);

    let mut import_form = col()
        .key("smart-media-import-form")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(import_row)
        .child(btn_import);

    if s.image_gen_drawer.has_configured_tools() {
        let gen_label = s.catalog.lookup("image-gen-open-button");
        let btn_generate = ellipsize_button(
            zonda_button_secondary(gen_label.clone(), &s.kit).control_size(ControlSize::Large),
            gen_label,
        )
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.open_image_gen_drawer();
        })
        .build(&s.kit)
        .key("btn-media-generate-image")
        .w_full()
        .min_w(0.0);
        import_form = import_form.child(btn_generate);
    }

    if s.has_configured_video_gen_trigger() {
        let gen_video_label = s.catalog.lookup("video-gen-trigger-button");
        let btn_generate_video = ellipsize_button(
            zonda_button_quiet(gen_video_label.clone(), &s.kit)
                .control_size(ControlSize::Large),
            gen_video_label,
        )
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.open_video_gen_drawer();
        })
        .build(&s.kit)
        .key("btn-media-generate-video")
        .w_full()
        .min_w(0.0);
        import_form = import_form.child(btn_generate_video);
    }

    // When all missing media is resolved but external PathReference assets remain, offer
    // Consolidate Into Project under the import button as the quieter of the two actions.
    if missing_media.is_empty() && linked_count > 0 {
        let consolidate_label = s.catalog.lookup("media-consolidate-button");
        let consolidate_tip = s.catalog.lookup("media-consolidate-tooltip");
        let btn_consolidate_project = ellipsize_button(
            zonda_button_quiet(consolidate_label.clone(), &s.kit)
                .control_size(ControlSize::Large),
            consolidate_label,
        )
        .help(consolidate_tip)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_consolidate_media();
            tx.instant();
        })
        .build(&s.kit)
        .key("btn-media-consolidate-project")
        .w_full()
        .min_w(0.0);
        import_form = import_form.child(btn_consolidate_project);
    }

    panel = panel.child(import_form);

    // 3. Inline localized feedback: an error banner, or else a notice banner.
    if let Some(err_msg) = s.smart_media_panel.error() {
        panel = panel.child(zonda_callout_banner(
            "media-panel-error",
            CalloutVariant::Danger,
            err_msg.to_string(),
            &s.kit,
        ));
    } else if let Some(notice_msg) = s.smart_media_panel.notice() {
        panel = panel.child(zonda_callout_banner(
            "media-panel-notice",
            CalloutVariant::Success,
            notice_msg.to_string(),
            &s.kit,
        ));
    }

    // 4. Smart Media assets: name and storage mode, then kind and size (and "Missing" when the
    //    source cannot be resolved), then the path.
    let mut list_col = col()
        .key("smart-media-list")
        .w_full()
        .min_w(0.0)
        .max_h(360.0)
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
        let unused_font_badge = s.catalog.lookup("media-font-unused-badge");
        let fonts = ProjectFonts::already_loaded(project);
        let row_keys = allocate_media_row_keys(&items);
        for (item, keys) in items.into_iter().zip(row_keys) {
            let storage_label = s.catalog.lookup(item.storage_badge.label_key());
            let kind_label = s.catalog.lookup(media_kind_label_key(item.kind));
            let size_label = format_media_size(item.size_bytes);
            let font = project
                .media
                .get(&item.id)
                .and_then(|media| loaded_font(&fonts, media));
            let meta_line = if let Some(font) = &font {
                format!("{kind_label} · {} · {size_label}", font.family_name)
            } else if item.width > 0 && item.height > 0 {
                format!("{kind_label} · {}×{} · {size_label}", item.width, item.height)
            } else {
                format!("{kind_label} · {size_label}")
            };
            let path_display = display_media_path(&item.asset_path, item.storage, s.headless);
            let display_name = item.display_name.clone();
            let item_key = keys.item;
            let row_top_key = keys.row_top;
            let row_meta_key = keys.row_meta;
            let name_key = keys.name;
            let storage_badge_key = keys.storage_badge;
            let missing_badge_key = keys.missing_badge;
            let font_badge_key = keys.font_badge;
            let path_key = keys.path;

            let mut meta_row = row()
                .key(row_meta_key)
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(zonda_selectable(
                    text(meta_line)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                    &s.kit,
                ));

            let font_usage = font.map_or(FontUsage::NotLoaded, |font| font.usage);
            let problem = if let Some(reason) = item.missing_reason {
                Some((
                    missing_badge_key,
                    missing_item_badge.clone(),
                    missing_media_reason_key(reason),
                    t.status_error,
                ))
            } else if item.kind == MediaKind::Font {
                font_problem_key(font_usage).map(|tip_key| {
                    (
                        font_badge_key,
                        unused_font_badge.clone(),
                        tip_key,
                        t.text_primary,
                    )
                })
            } else {
                None
            };
            if let Some((badge_key, badge, tip_key, color)) = problem {
                meta_row = meta_row.child(
                    el().key(badge_key)
                        .help(s.catalog.lookup(tip_key))
                        .shrink()
                        .child(zonda_selectable(
                            text(badge)
                                .font(DirectionCTheme::sans(11.0, 600.0))
                                .color(color),
                            &s.kit,
                        )),
                );
            }

            let title_block = col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .selection_group(true)
                .child(
                    row()
                        .key(row_top_key)
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(zonda_selectable(
                            text(display_name.clone())
                                .key(name_key)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(12.0, 500.0))
                                .color(t.text_primary),
                            &s.kit,
                        ))
                        .child(
                            el().key(storage_badge_key).shrink().child(zonda_selectable(
                                text(storage_label)
                                    .font(DirectionCTheme::sans(11.0, 500.0))
                                    .color(t.text_muted),
                                &s.kit,
                            )),
                        ),
                )
                .child(meta_row)
                .child(zonda_selectable(
                    text(path_display)
                        .key(path_key)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                    &s.kit,
                ));

            let entry = ListRow::new(display_name)
                .key(item_key)
                .control_size(ControlSize::Small)
                .title_with(move |_font, _ink| title_block)
                .build(&s.kit);

            list_col = list_col.child(entry);
        }
    }

    let list_col = list_col
        .scroll(ScrollSpec::default())
        .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t));

    panel.child(list_col)
}
