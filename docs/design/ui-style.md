# Zonda UI style

How Zonda's window looks, and why. The design itself is `docs/design/workbench-spec.md`; this is what to follow when building a panel. The values live in `apps/kit/theme.blood`, and `apps/kit_gallery` shows every piece in every state: `tools/blood build kit_gallery.main -o out/kit_gallery`, then `out/kit_gallery --look light`.

The idea: a quiet workbench. The picture is the only loud thing on screen, panes float around it on a plain stage, and words say what things do.

## Colour

Take colours only from `desk.theme`. Neutral Studio Graphite (Dark) and Alabaster (Light) palettes keep the chrome quiet so the artwork leads. Every surface and text token has one job and exists in both looks. `kit_tests.blood` checks that each pair carrying words meets WCAG AA (>= 4.5:1 normal, >= 3.0:1 disabled), and `zonda_ui`'s `contrast_tests.blood` measures every word in the window, at rest and under the pointer. Show new states there.

| Token | Its job |
|---|---|
| `bg_canvas` | The stage: what the panes float on (`0x0F1012` Dark, `0xE7E9ED` Light) |
| `bg_surface` | A pane, a menu, a dialog (`0x1B1C20` Dark, `0xFFFFFF` Light) |
| `bg_surface_raised` | A button, a code block, bottom stop of lit cards (`0x292B31` Dark, `0xF0F2F5` Light) |
| `bg_surface_hover` | Whatever the pointer is over (`0x32353C` Dark, `0xE4E7ED` Light) |
| `bg_input`, `bg_input_shade` | What you type into and the top shade of recessed wells (`0x131418`/`0x0D0E11` Dark, `0xEFF1F4`/`0xE8EAEF` Light) |
| `bg_lit` | Top catch-light stop for lifted thumbs and controls (`0x35373F` Dark, `0xFFFFFF` Light) |
| `border_subtle`, `border_strong` | Hairlines and thumbnail insets; field hover edges and scroll thumbs |
| `accent`, `accent_hover`, `accent_ink` | The one main action (tonal blue continuity on rest and hover—no white/black inversion, always `0xFFFFFF` ink at >= 4.5:1) |
| `accent_text` | Accent-coloured words, links, active indices, status text, and the slim playhead (`0x74AEFF` Dark, `0x005CE0` Light, >= 4.5:1 on surfaces) |
| `accent_soft` | Behind what is chosen: a row, a chip, a toggle button that stays on |
| `pane_rim`, `glass_rim`, `accent_rim` | Directional lit glass rims and subtle floating contour edges |
| `shade`, `pane_shade`, `thumb_shade` | Shadow opacities for floating overlays, Light-mode panes, and lifted thumbs/thumbnails |
| `text_primary`, `text_secondary`, `text_muted` | Content; what matters less; hints and quiet metadata |
| `text_disabled` | Words on what can't be used now: 3 to 1 or more |
| `status_ok`, `status_warn`, `status_error` | Done; needs a look; failed or can't be undone. Each has a `_soft` for behind a message |
| `accent_rose`, `accent_blush` | Sound and captions on the timeline, nowhere else |

- One accent-filled button in a region at most. In the top bar it is Export (`ButtonSize.Md`).
- Never write a colour in a panel. The exception is what the document holds: page colours, swatches, safe zones.
- Use `t.accent_text` (never `t.accent`) for accent-coloured text on pane/row surfaces so Dark mode stays >= 4.5:1.
- Don't check only the dark look.

## Values

Every panel in `apps/zonda_ui` is made of the pieces of `apps/kit`, and no panel writes a corner, a gap, a padding, a letter size or a height as a number: it takes the name from `kit`. `apps/zonda_ui/style_tests.blood` reads the code of the window and fails with the file and the line where one does. What has a reason to be a number is in that test's one list, with the reason: pictures and the canvas, the lanes and the ruler of the timeline, how much of a long list is seen, and what the project itself holds. An exception names the value, like `min_h: 74.0`, not the line, so another number on the same line still fails. Before adding to it, look for a value below that fits.

| | Values |
|---|---|
| Corners | `RADIUS_PANE` 16: panes, menus, dialogs, drawers. `RADIUS_WELL` 12: recessed wells (segmented tab tracks, chat composer, Spotlight command bar, user chat bubbles). `RADIUS_CONTROL` 8: controls, fields, rows, and `in_well` pills inside a `RADIUS_WELL` box. `RADIUS_SMALL` 4: small marks, framed thumbnails, and `in_box` controls inside a `RADIUS_CONTROL` box |
| Gaps and padding | `SPACE_HAIR` 2, `SPACE_XS` 4, `SPACE_SM` 8, `SPACE_MD` 12, `SPACE_LG` 16, `SPACE_XL` 24 |
| Between panes, and to the window's edge | `SPACE_GAP` 8, from `pkg/layout` |
| Shadows | `PANE_SHADOW_BLUR` 22 / `PANE_SHADOW_DY` 5 (Light panes); `THUMB_SHADOW_BLUR` 5 / `THUMB_SHADOW_DY` 1 (thumbs, `in_well` pills, framed thumbnails); `FLOAT_BLUR` 36 / `FLOAT_DY` 12 (menus, popovers, dialogs, drawers) |
| Letters | `TYPE_TINY_PT` 11, `TYPE_SMALL_PT` 12, `TYPE_UI_PT` and `TYPE_BODY_PT` 13, `TYPE_NAME_PT` and `TYPE_BAR_PT` 15, `TYPE_TITLE_PT` 18 |
| Heights | `CONTROL_SM` 24 in rows, `CONTROL_MD` 28 (buttons, segmented tabs, top-bar Export), `CONTROL_LG` 32 for fields, rows and dialog footer actions. `ROW_TWO_LINES` 48. Top bar `TOP_BAR_H` 52, command bar `BAR_H` 36 |
| Icons | `ICON_ARROW` 12 beside words, `ICON_ROW` 14 in a row and a button 24 high, `ICON_BUTTON` 16 in a larger button, `ICON_MAIN` 18 for a Play 32 high |
| Lines | `OUTLINE_W` 2, `HAIRLINE_W` 1 |

## Shape, surfaces, and room

- **Canonical surface recipes (`apps/kit/theme.blood`)**:
  - `kit.pane_style(t)`: in Dark, directional top-lit `glass: .Surface` (`glass_rim`, `sheen: 0.25`, `corner: 0.2`, `wash: 0.004`) with no uniform 1 px outline; in Light, soft ambient shadow (`PANE_SHADOW_BLUR/DY`, `pane_shade: 0.10`) with subtle `pane_rim`. Panes keep circular corners (`CornerShape.Rounded`) so `clip_children: true` scroll clipping matches the pane contour.
  - `kit.bar_style(t)`: Spotlight-style floating command bar (`RADIUS_WELL`, `CornerShape.Squircle`, `glass: .Flat`) with interactive hover/press states and a uniform `2 pt` `OUTLINE_W` focus/press ring in both looks.
  - `kit.well_style(t)`: recessed vertical gradient well (`bg_input_shade -> bg_input`, `RADIUS_WELL`, `.Squircle`, borderless at rest) for segmented tab tracks and the chat composer.
  - `kit.lit_fill(t)` & `kit.said_style(t)`: subtle top-lit vertical gradient for lifted thumbs inside wells and user chat bubbles.
  - `kit.picture_style(t)`: framed thumbnail container (`1 px` `border_subtle` inset + `THUMB_SHADOW_BLUR/DY` contact shadow) so dark artwork never vanishes into dark rows.
  - `kit.float_style(t)`: overlays float with `FLOAT_BLUR`/`FLOAT_DY`, circular `CornerShape.Rounded` corners by default (compatible with `clip_children: true` drawers and sheets), and soft `fade_enter: true` (`enter_dy: 6.0`), without `fade_exit` so drawers and dialogs dismiss immediately without lingering over the canvas. Unclipped popovers and `menu_card` opt into `CornerShape.Squircle` in `apps/kit/overlay.blood`.
- **Continuous squircles and optical cap-height centering**: interactive controls (`apps/kit/states.blood`), banners, badges, tooltips, unclipped popovers, and menus use `CornerShape.Squircle` and `TextTrim.Cap` for single-line labels. Clipping containers (`clip_children: true`: panes, drawers, text areas, chat bubbles, timeline clips) keep circular `.Rounded` corners so clipping matches the contour, and multiline editors keep `TextTrim.None`. Interactive controls leave `animate: false` because `Style.animate` couples FLIP X/Y geometry springs and non-text-color rebuild interpolation in `pkg/ui` (while Paint-path hover/press states do not read `Style.animate`). Left and right pane scroll containers use `scroll_fade_top: 12u8`.
- **A corner inside another is the outer one minus the room between them** (`kit.inner_corner`), and never less than 4. What stands `SPACE_XS` (4) inside a `RADIUS_WELL` (12) well has `RADIUS_CONTROL` (8, `in_well: true`); what stands inside a `RADIUS_CONTROL` (8) box has `RADIUS_SMALL` (4, `in_box: true`).
- Nothing is a pill except what is truly round or a floating status pill: Play, the canvas rotate button, sliders, switches, scroll bars, dots, the project bubble (`32px` circle in the top bar, `22px` in lists), and the Lit Glass `preview_says` pill (`glass: .Pill`, `corners: .Capsule`, `accent_rim`).
- Side panes use `zonda_ui.PANE_PAD` (`SPACE_MD`, 12 pt) at their edge, `zonda_ui.WORDS_IN` (`SPACE_SM`, 8 pt) before words that stand in no piece, and `zonda_ui.pane_room` for the inner width.
- No box that only groups. Use room: 4 between related controls, 8 inside a group, 12 to 16 between groups.
- A heading, a field and a row keep 8 free before their words, so that words below each other start on one line.
- A piece knows how wide it is: `kit.button_width`, `chip_width`, `badge_width`, and `ButtonSize.pad`. Don't add its padding by hand.

## States

Every piece says its state in the same way (`apps/kit/states.blood`), in both looks:

| State | Look |
|---|---|
| At rest | Its own fill, or none |
| Pointed at | `bg_surface_hover`; what throws something away `status_error_soft`; a field gets an edge instead, for its fill says that one types there |
| Pressed | The fill as at rest, and an outline of 2 in `accent` |
| On the keyboard | The same as pressed: `ui` has one set of colours for both. The outline takes no room, so nothing moves |
| Chosen | `accent_soft` behind `text_primary`, also under the pointer |
| Off | Words in `text_disabled`. A row, a tab and a quiet button have no fill, the others that of a button |

What is filled with a strong colour (the main button, Play) draws back from the outline, which would not be seen on it. What it stands on is seen between the two.

## Letters

Instrument Sans comes with the app (`kit.sans`, or `kit.font_ui`, `font_body`, `font_small`, `font_name`). Text is 13, small text 12, and nothing is below 11. `kit.numbers` for numbers that change in place; `kit.mono_tabular` only for code.

Never use the system's typeface, as `ui.Font.sized` with a `ui.FACE_*` does: on Ubuntu it is DejaVu Sans, which is wider, and words get cut off (#282). `contrast_tests.blood` finds such words. A test that opens a window of its own calls `Shell.dress` first, as the app does, or it measures in the system's typeface.

Side panes are narrow and Spanish is longer than English. Use `line` for what may be cut and `unbroken` for what may not, and measure instead of guessing.

A value that can only be read, like a size or a path, is a `zonda_ui.readout`: it looks like a `line`, and can be selected and copied whole. Longer text is `kit.selectable_text`.

## Controls

| Use | For |
|---|---|
| `kit.button_primary` | The one main action of a region (solid blue with directional `accent_rim` catch-light) |
| `kit.button_secondary` | Other actions that need to be seen; set `in_well: true` when lifted inside a shaded well |
| `kit.button_quiet` | Actions beside a heading or in a row |
| `kit.button_danger` | What can't be undone |
| `kit.icon_button` | A button with an icon, where a word has no room or everyone knows the icon. `in_row` for one in a row, `in_well` inside a shaded well, and `is_seen: false` while nobody is there |
| `kit.tab_bar` | Recessed segmented control (`well_style` track, `TAB_H = CONTROL_MD`) with an elevated neutral thumb (`lit_fill` + contact shadow), reserving blue accent for primary actions |
| `kit.section_heading` | Calm `font_small_medium()` + `text_secondary` heading with optional count and trailing action |
| `kit.list_row`, `kit.row` | Anything chosen from a list; `row` for one that holds something else than words |
| `kit.row_style`, `button_style`, `bare_style` | The look of a box that a panel has to fill itself: a row that is dragged or has buttons of its own, a button that holds more than words, a picture or a slider that is pressed |
| `kit.text_field` with `zonda_ui.field_keys`, or `zonda_ui.line_field` | One line to type, with Enter and with Ctrl+Z kept from the project |
| `kit.chip`, `kit.badge` | A small choice that is on or off; a word about a state, which can't be pressed |
| `kit.popover`, `kit.menu` | What opens beside a control |
| `kit.drawer`, `kit.dialog` | What needs the whole attention |

- Words, not icons (`kit.Icon` has all there are). An arrow for "opens" or "folds", play and close may be icons, each with a label and a tooltip.
- Every control has a label (`probe.note .Label`), can be reached and used with the keyboard, and shows that it has the focus.
- Something chosen is marked by its fill, not by a stripe or an outline.
- Something that can't be used now stays in place, with its words in `text_disabled` and `v.describe(ui.DISABLED, "")`. Don't fade it with `opacity`: its words get too faint.
- The colour under the pointer has to suit the words on it. `status_*` and `accent` are for words and fills, not for a hover behind other words.
- Only a person picks a layer or a clip. Nothing is picked when something opens, and Edit then shows what belongs to the whole output.
- The pointer changes colours through `Style.hover_*` (and `inherit_hover` for the words inside). Don't call `v.is_hovered`, `v.hovered` or `v.hover_within`: one call anywhere makes the whole window draw anew each time something else is under the pointer, which breaks the frame limit while scrolling.

## Words

Every visible text comes from Fluent, in `pkg/i18n/locales/en/shell.ftl` and `es/shell.ftl`; then run `python3 pkg/i18n/gen_bundled.py`.

The screen speaks plainly. The code, the widget names and `GLOSSARY.md` keep their own terms.

| On screen | In the code |
|---|---|
| Output | Deliverable |
| Carousel, Poster, Reel | Static, Timed |
| Versions | History, Time Travel, snapshots |
| Edit | Inspector |
| Caption | Copy Doc |
| Media | Smart Media |
| AI, or its own name (Claude) | agent |

- A healthy state says nothing. Say something when the person can act on it.
- An empty place says in one sentence what is missing and what to do.
- No text that repeats the heading above it.
- A tooltip says what the control does, and its shortcut. Keys are written as words: Ctrl+K, Enter, Esc.
- Nothing lies over the picture while someone decides about it: menus open beside it, and the canvas moves out of the command bar's way.
