//! Command Palette overlay built on `rune-kit-core` (`TextInput`, `ListRow`, `Keybind`).
//!
//! The palette view stays behind a narrow [`PaletteHost`] seam (like `ChatHost` and
//! `TranscriptHost`) so the `rune-kit-core` overlay can be wired into `ShellState` without
//! reaching into the shell's private palette state. Wave 2 implements [`PaletteHost`] for
//! `ShellState` and calls [`view_command_palette_overlay`] from `shell.rs`.

use rune::{El, KeyEvent, Spring, TextEdit, Tx, col, el, row, text};
use rune_kit_core::{ControlSize, Keybind, KeybindVariant, Kit, ListRow, TextInput};

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::palette::{PaletteAction, PaletteMatch};
use crate::theme::DirectionCTheme;

const PALETTE_INPUT_KEY: &str = "command-palette-input";
const PALETTE_DIALOG_W: f32 = 580.0;
const MAX_VISIBLE_PALETTE_ITEMS: usize = 7;

/// Host seam implemented by `ShellState` so the Command Palette overlay can live in its own
/// module while reading the palette state machine and dispatching palette actions.
pub(crate) trait PaletteHost: 'static {
    fn palette_filtered(&self) -> &[PaletteMatch];
    fn palette_selected_index(&self) -> usize;
    fn palette_input(&self) -> &TextEdit;
    fn palette_input_mut(&mut self) -> &mut TextEdit;
    fn palette_catalog(&self) -> &I18nCatalog;
    fn palette_theme(&self) -> DirectionCTheme;
    fn palette_kit(&self) -> &Kit;
    fn palette_handle_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool;
    fn palette_close(&mut self);
    fn palette_confirm_action(&mut self, action: PaletteAction, tx: &mut Tx);
}

/// Splits a formatted shortcut display string (for example `"Ctrl+Shift+Z"` or `"⌘⇧Z"`) into
/// keycaps for `rune-kit-core`'s `Keybind`.
fn shortcut_keycaps(shortcut: &str) -> Vec<String> {
    if shortcut.contains('+') {
        return shortcut
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect();
    }

    let mut keys = Vec::new();
    let mut suffix = String::new();
    for ch in shortcut.chars() {
        if matches!(ch, '⌘' | '⇧' | '⌥' | '⌃') {
            if !suffix.is_empty() {
                keys.push(std::mem::take(&mut suffix));
            }
            keys.push(ch.to_string());
        } else {
            suffix.push(ch);
        }
    }
    if !suffix.is_empty() {
        keys.push(suffix);
    }
    if keys.is_empty() && !shortcut.is_empty() {
        keys.push(shortcut.to_string());
    }
    keys
}

/// Renders the Command Palette overlay card: a square 580pt `role="dialog"` on a click-to-close
/// modal backdrop, with a `rune-kit-core` `TextInput` search field, a 7-slot `ListRow` results
/// list (with `Keybind` shortcut keycaps), and a footer count/hint line.
pub(crate) fn view_command_palette_overlay<S: PaletteHost>(s: &S, overlays: &mut Vec<El>) -> El {
    let t = s.palette_theme();
    let kit = s.palette_kit();
    let catalog = s.palette_catalog();
    let dialog_label = catalog.lookup("palette-dialog-label");
    let placeholder = catalog.lookup("palette-search-placeholder");
    let no_results = catalog.lookup("palette-no-results");
    let footer_hints = catalog.lookup("palette-footer-hints");
    let disabled_badge = catalog.lookup("palette-disabled-badge");

    let matches = s.palette_filtered();
    let selected = s.palette_selected_index();

    let mut count_args = FluentArgs::new();
    count_args.set("count", matches.len() as i64);
    let results_count = catalog.lookup_args("palette-results-count", &count_args);

    let search_input = TextInput::new(s.palette_input())
        .label(placeholder.clone())
        .placeholder(placeholder)
        .text_style(DirectionCTheme::sans(12.5, 400.0))
        .width(None)
        .plain()
        .on_edit(|s: &mut S| s.palette_input_mut())
        .on_key(|s: &mut S, ev: &KeyEvent, tx: &mut Tx| s.palette_handle_key(ev, tx))
        .build(kit)
        .key(PALETTE_INPUT_KEY)
        .grow(1.0);

    let search_row = row()
        .key("command-palette-search-row")
        .w_full()
        .h(40.0)
        .px(16.0)
        .fill(t.bg_input)
        .items_center()
        .child(search_input);

    let mut results_col = col().key("command-palette-results").w_full().py(4.0);

    if matches.is_empty() {
        results_col = results_col.child(
            el().key("command-palette-empty")
                .w_full()
                .h(40.0)
                .center()
                .child(
                    text(no_results)
                        .font(DirectionCTheme::sans(12.0, 400.0))
                        .color(t.text_muted),
                ),
        );
    } else {
        let total = matches.len();
        let window_start =
            if total <= MAX_VISIBLE_PALETTE_ITEMS || selected < MAX_VISIBLE_PALETTE_ITEMS {
                0
            } else {
                selected + 1 - MAX_VISIBLE_PALETTE_ITEMS
            };
        let window_end = (window_start + MAX_VISIBLE_PALETTE_ITEMS).min(total);

        for (slot_idx, item_idx) in (window_start..window_end).enumerate() {
            let Some(entry) = matches.get(item_idx) else {
                continue;
            };
            let item = &entry.item;
            let is_selected = item_idx == selected;
            let item_enabled = item.enabled;
            let item_title = item.title.clone();
            let item_subtitle = item.subtitle.clone();
            let item_category = item.category.clone();
            let item_shortcut = item.shortcut.clone();
            let row_action = item.action.clone();

            let title_color = if !item_enabled {
                t.text_muted
            } else if is_selected {
                t.text_primary
            } else {
                t.text_secondary
            };

            let visible_title = item_title.clone();
            let visible_category = item_category.clone();
            let visible_subtitle = item_subtitle.clone();
            let label_col = col()
                .key(format!("palette-item-labels-{slot_idx}"))
                .w(312.0)
                .gap(2.0)
                .child(
                    text(visible_title)
                        .w(312.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            12.5,
                            if is_selected { 600.0 } else { 500.0 },
                        ))
                        .color(title_color),
                );
            let label_col = match visible_subtitle {
                Some(sub) => label_col.child(
                    text(sub)
                        .w(312.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                ),
                None => label_col,
            };

            let right_slot = if !item_enabled {
                el().key(format!("palette-item-disabled-{slot_idx}")).child(
                    text(disabled_badge.clone())
                        .font(DirectionCTheme::sans(11.0, 500.0))
                        .color(t.text_muted),
                )
            } else if let Some(shortcut) = item_shortcut {
                let keycaps = shortcut_keycaps(&shortcut);
                let keybind = Keybind::new(&keycaps)
                    .variant(KeybindVariant::Ghost)
                    .build(kit);
                el().key(format!("palette-item-shortcut-{slot_idx}"))
                    .child(keybind)
            } else {
                el().key(format!("palette-item-spacer-{slot_idx}"))
                    .size(1.0, 1.0)
                    .a11y_hidden()
            };

            let item_label = item_title.clone();
            let left_row = row()
                .key(format!("palette-item-left-{slot_idx}"))
                .items_center()
                .gap(8.0)
                .child(
                    el().key(format!("palette-item-bar-{slot_idx}"))
                        .size(0.0, 0.0)
                        .a11y_hidden(),
                )
                .child(
                    el().key(format!("palette-item-cat-{slot_idx}"))
                        .w(72.0)
                        .child(
                            text(visible_category)
                                .w(72.0)
                                .truncate()
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(t.text_muted),
                        ),
                )
                .child(label_col);

            let row_el = ListRow::new(item_label.clone())
                .key(format!("palette-item-{slot_idx}"))
                .control_size(ControlSize::Regular)
                .selected(is_selected)
                .title_with(move |_font, _ink| {
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(left_row)
                        .child(right_slot)
                })
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    if item_enabled {
                        tx.instant();
                        s.palette_confirm_action(row_action.clone(), tx);
                    }
                })
                .build(kit)
                .role("option")
                .label(item_label)
                .w_full()
                .h(40.0)
                .pl(6.0)
                .pr(14.0)
                .py(0.0)
                .fill(if is_selected {
                    t.bg_surface_raised
                } else {
                    t.bg_surface
                })
                .motion(Spring::NONE);

            results_col = results_col.child(row_el);
        }
    }

    let footer = row()
        .key("command-palette-footer")
        .w_full()
        .h(28.0)
        .px(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .child(
            text(footer_hints)
                .w(360.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        )
        .child(
            text(results_count)
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.text_secondary),
        );

    let dialog = col()
        .key("command-palette-dialog")
        .role("dialog")
        .label(dialog_label)
        .w(PALETTE_DIALOG_W)
        .fill(t.bg_surface)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut S| {})
        .child(search_row)
        .child(results_col)
        .child(footer);

    let overlay = col()
        .key("command-palette-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .pt(72.0)
        .items_center()
        .fill(t.bg_canvas.alpha(0.68))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut S, tx: &mut Tx| {
            tx.instant();
            s.palette_close();
        })
        .child(dialog);
    overlays.push(overlay);
    el().size(0.0, 0.0).a11y_hidden()
}
