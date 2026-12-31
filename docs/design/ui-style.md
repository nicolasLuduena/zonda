# Zonda UI style

How Zonda's window looks, and why. The design itself is `docs/design/workbench-spec.md`; this is what to follow when building a panel. The values live in `apps/kit/theme.blood`, and `apps/kit_gallery` shows every piece in every state: `tools/blood build kit_gallery.main -o out/kit_gallery`, then `out/kit_gallery --look light`.

The idea: a crisp **Matte Editorial** workbench with unmistakable Zonda brand warmth. The artwork leads on a quiet stage, flat matte panes with architectural `1 pt` hairlines sit beside draggable outer activity rails, and words say what things do.

## Colour

Take colours only from `desk.theme`. **Midnight Plum Studio (Dark)** and **Warm Cream Editorial (Light)** palettes establish clear OKLCH lightness separation between stage, pane, raised control, recessed well, and selected surfaces while keeping the chrome restrained so the artwork leads. Every surface and text token has one job and exists in both looks. `kit_tests.blood` checks that each pair carrying words meets WCAG AA (>= 4.5:1 normal, >= 3.0:1 disabled) and pins surface separation, and `zonda_ui`'s `contrast_tests.blood` measures every word in the window, at rest and under the pointer. Show new states there.

Brand constants (`apps/kit/theme.blood`): `BRAND_CREAM` (`0xFDF0D5`), `BRAND_PLUM` (`0x331832`), `BRAND_MIST` (`0xC6D8D3`), `BRAND_RUBY` (`0xD81E5B`), `BRAND_CORAL` (`0xF0544F`).

| Token | Its job |
|---|---|
| `bg_canvas` | The stage: what the panes and outer rails sit on (`0x070507` Dark, `0xE6DCCD` Light) |
| `bg_surface` | A pane, a menu, a dialog, a Matte Spotlight bar (`0x201621` Dark, `0xFFFEFB` Light) |
| `bg_surface_raised` | A secondary button, a user bubble, a keycap, active dark rail pill (`0x382939` Dark, `0xEFEAE1` Light) |
| `bg_surface_hover` | Whatever the pointer is over (`0x463547` Dark, `0xE6DDD1` Light) |
| `bg_input`, `bg_input_shade` | Flat matte recessed wells and inputs (`0x0C070C` Dark, `0xE8E2D7` Light) |
| `bg_lit` | Matte flat control fill stop (`0x382939` Dark, `0xFFFEFB` Light) |
| `border_subtle`, `border_strong` | Hairlines and thumbnail insets (`0x3A2D3B`/`0x766877` Dark, `0xDCD5C9`/`0x998694` Light); field hover edges and scroll thumbs |
| `pane_border`, `control_hairline` | Matte architectural `1 pt` pane border (`0x342735` Dark, `0xD4C8B6` Light) and control hairline (`rgba(0xFFF0F6, 0.08)` Dark, `rgba(0x331832, 0.12)` Light) |
| `rail_hover_bg` | Subtle hover pill behind inactive outer activity rail icons (`0x382939` Dark, `0xDED3C2` Light) |
| `accent`, `accent_hover`, `accent_ink` | The one main action in flat Zonda Ruby (`0xD81E5B`, hover `0xC21850` Dark / `0xBE164E` Light, always `0xFFFDF8` ink at >= 4.5:1) |
| `accent_text` | Accent-coloured words, links, active indices, and status text (`0xFB8981` Dark, `0xBA1C4E` Light, >= 4.5:1 on surfaces) |
| `accent_soft` | Behind what is chosen: a row, a chip, a toggle button that stays on (`0x592443` Dark, `0xD0E2DC` Eucalyptus Mist Light) |
| `pane_rim`, `shade` | Floating overlay `1 pt` contour rim (`rgba(0xF6E4EC, 0.20)` Dark, `rgba(0x331832, 0.13)` Light) and restrained float shadow opacity (`0.45` Dark, `0.14` Light) |
| `text_primary`, `text_secondary`, `text_muted` | Content (`0xFDF0D5`/`0x331832`); secondary (`0xB4C6C1`/`0x5A3B59`); hints and quiet metadata (`0x9DA8A4`/`0x6F556E`) |
| `text_disabled` | Words on what can't be used now: 3 to 1 or more (`0x747C79` Dark, `0x897586` Light) |
| `status_ok`, `status_warn`, `status_error` | Done; needs a look; failed or can't be undone. Each has a `_soft` for behind a message |
| `accent_rose`, `accent_blush` | Sound and captions on the timeline, nowhere else |
| `brand_crest`, `brand_ruby`, `brand_wake`, `brand_coral`, `brand_mist` | Ornament, the 3-wave Zonda Wave mark, Start Screen cards, and the timeline playhead (`brand_coral` in Dark, `brand_ruby` in Light) — never for body text |

- One accent-filled button in a region at most. In the top bar it is flat Matte Ruby `Export` (`ButtonSize.Md`).
- Never write a colour in a panel. The exception is what the document holds: page colours, swatches, safe zones.
- Use `t.accent_text` (never `t.accent`) for accent-coloured text on pane/row surfaces so Dark mode stays >= 4.5:1.
- Don't check only the dark look.

## Values

Every panel in `apps/zonda_ui` is made of the pieces of `apps/kit`, and no panel writes a corner, a gap, a padding, a letter size or a height as a number: it takes the name from `kit`. `apps/zonda_ui/style_tests.blood` reads the code of the window and fails with the file and the line where one does. What has a reason to be a number is in that test's one list, with the reason: pictures and the canvas, the lanes and the ruler of the timeline, how much of a long list is seen, and what the project itself holds. An exception names the value, like `min_h: 74.0`, not the line, so another number on the same line still fails. Before adding to it, look for a value below that fits.

| | Values |
|---|---|
| Corners | `RADIUS_PANE` 16: panes, menus, dialogs, drawers. `RADIUS_WELL` 12: recessed wells (chat composer, Matte Spotlight command bar, expanded command palette, user chat bubbles). `RADIUS_CONTROL` 8: controls, fields, rows, rail icon pills, and `in_well` pills inside a `RADIUS_WELL` box. `RADIUS_SMALL` 4: small marks, framed thumbnails, and `in_box` controls inside a `RADIUS_CONTROL` box |
| Gaps and padding | `SPACE_HAIR` 2, `SPACE_XS` 4, `SPACE_SM` 8, `SPACE_MD` 12, `SPACE_LG` 16, `SPACE_XL` 24 |
| Between panes, and to the window's edge | `SPACE_GAP` 8, `RAIL_WIDTH` 42, `RAIL_GAP` 4, from `pkg/layout` |
| Shadows | `PANE_SHADOW_BLUR` 0 / `PANE_SHADOW_DY` 0 (panes are matte flat); `THUMB_SHADOW_BLUR` 0 / `THUMB_SHADOW_DY` 0 (controls and thumbnails use crisp hairlines); `FLOAT_BLUR` 24 / `FLOAT_DY` 8 (floating overlays only: menus, popovers, dialogs, drawers, expanded command palette) |
| Letters | `TYPE_TINY_PT` 11, `TYPE_SMALL_PT` 12, `TYPE_UI_PT` and `TYPE_BODY_PT` 13, `TYPE_NAME_PT` and `TYPE_BAR_PT` 15, `TYPE_TITLE_PT` 18 (display minimum for Piazzolla) |
| Heights | `CONTROL_SM` 24 in rows and compact layer group headers, `ROW_COMPACT` 26 for compact layer/clip tree rows, `CONTROL_MD` 28 (buttons, top-bar Export, 28 pt top-bar Zonda Wave mark), `CONTROL_LG` 32 for fields, standard rows, rail icon buttons (`RAIL_BTN_SIZE`), and dialog footer actions. `ROW_TWO_LINES` 48 (two-line editorial cards and clean pane headers `PANE_HEADER_H`). Top bar `TOP_BAR_H` 52, command bar `BAR_H` 36 |
| Icons | `ICON_ARROW` 12 beside words, `ICON_ROW` 14 in a row and a button 24 high, `ICON_BUTTON` 16 in a larger button and command palette rows, `ICON_MAIN` 18 for Play and activity-rail icons |
| Lines | `OUTLINE_W` 2, `HAIRLINE_W` 1 |

## Shape, surfaces, and room

- **Canonical Matte Editorial surface recipes (`apps/kit/theme.blood`)**:
  - `kit.pane_style(t)`: flat `bg_surface`, circular corners (`CornerShape.Rounded`, `clip_children: true`), crisp `1 pt` matte `pane_border`, **`glass: .Flat`, `glass_rim: .None`, `shadow_blur: 0.0`**.
  - `kit.bar_style(t)`: Matte Spotlight command bar (`bg_surface`, `RADIUS_WELL`, `CornerShape.Squircle`, `1 pt` `pane_border`, hover `bg_surface_raised` / `border_strong`, pressed `accent`), no glass sheen and no drop shadow.
  - `kit.well_style(t)`: flat matte recessed well (`bg_input`, `RADIUS_WELL`, `.Squircle`, crisp `1 pt` `border_subtle` hairline; no vertical gradient) for the chat composer and recessed input containers.
  - `kit.said_style(t)`: flat matte `bg_surface_raised` user chat bubble (no vertical gradient, circular corners for `clip_children: true`).
  - `kit.picture_style(t)`: framed thumbnail container with crisp `1 pt` `border_subtle` hairline and no contact shadow; canvas artwork in Dark mode also carries a subtle `1 pt` `pane_border` hairline so near-black artwork stays distinct from `0x070507`.
  - `kit.float_style(t)` (only true floating overlays — menus, popovers, dialogs, drawers, expanded command palette): `1 pt` `pane_rim` + restrained shadow (`FLOAT_BLUR: 24.0`, `FLOAT_DY: 8.0`, `shade: 0.45` Dark / `0.14` Light), circular corners by default (compatible with `clip_children: true`), `fade_enter: true` (`enter_dy: 6.0`), **never `fade_exit`**. Unclipped popovers and `menu_card` opt into `CornerShape.Squircle` in `apps/kit/overlay.blood`.
- **Full 3-wave Zonda Wave mark (`apps/kit/brand_mark.blood`)**: antialiased vector mark rendering all three canonical waves (`brand_crest`, `brand_ruby`, `brand_wake`) in the top bar (`28 pt`, aligned above the `42 pt` left activity rail), on the Start Screen (`44 pt`), and in the Brand panel (`44 pt`) — never drop the third wave.
- **Draggable outer activity rails (`pkg/layout/layout.blood`, `apps/zonda_ui/rails.blood`)**: vertical `42 pt` icon rails at the left and right edges replace horizontal segmented pane tab bars. Clicking an active rail icon collapses its pane; dragging any icon (`> 5 px` threshold) reorders within a rail or docks across rails (with `2 pt` Ruby drop-gap line, `36 × 36 pt` offset matte drag ghost, and empty-rail edge drop zones); `Alt+Up/Down/Left/Right` provides full keyboard parity; `Ctrl+1`–`Ctrl+7` activate views directly; `"Reset rail layout"` in the Command Palette restores defaults. Both panes open with clean `48 pt` headers (`PANE_HEADER_H`): view title on the left (inline `<Conversation Title> ▾` switcher beside `Chat`) and at most one quiet contextual action (`New` or `Import`) on the right.
- **Compact Layers (`apps/zonda_ui/panels/layers/view.blood`)**: `26 pt` (`kit.ROW_COMPACT`) layer/clip rows, `24 pt` (`kit.CONTROL_SM`) slide/track group headers, and `4 pt` (`kit.SPACE_XS`) group gap.
- **Continuous squircles and optical cap-height centering**: interactive controls (`apps/kit/states.blood`), banners, badges, tooltips, unclipped popovers, and menus use `CornerShape.Squircle` and `TextTrim.Cap` for single-line labels. Clipping containers (`clip_children: true`: panes, drawers, text areas, chat bubbles, timeline clips) keep circular `.Rounded` corners so clipping matches the contour, and multiline editors keep `TextTrim.None`. Left and right pane scroll containers use `scroll_fade_top: 12u8`.
- **A corner inside another is the outer one minus the room between them** (`kit.inner_corner`), and never less than 4. What stands `SPACE_XS` (4) inside a `RADIUS_WELL` (12) well has `RADIUS_CONTROL` (8, `in_well: true`); what stands inside a `RADIUS_CONTROL` (8) box has `RADIUS_SMALL` (4, `in_box: true`).
- Nothing is a pill except what is truly round or a floating status pill: Play, the canvas rotate button, sliders, switches, scroll bars, dots, `22px` project list bubbles in the Command Palette, and the flat Matte Ruby `preview_says` capsule (`bg: t.accent`, `corners: .Capsule`, `glass: .Flat`).
- Side panes use `zonda_ui.PANE_PAD` (`SPACE_MD`, 12 pt) at their edge, `zonda_ui.WORDS_IN` (`SPACE_SM`, 8 pt) before words that stand in no piece, and `zonda_ui.pane_room` for the inner width.
- No box that only groups. Use room: 4 between related controls, 8 inside a group, 12 to 16 between groups.
- A heading, a field and a row keep 8 free before their words, so that words below each other start on one line.
- A piece knows how wide it is: `kit.button_width`, `chip_width`, `badge_width`, and `ButtonSize.pad`. Don't add its padding by hand.

## States

Every piece says its state in the same way (`apps/kit/states.blood`), in both looks:

| State | Look |
|---|---|
| At rest | Flat matte fill (with `1 pt` `control_hairline` on `.Secondary`, `in_well`, and active rail pills), or none |
| Pointed at | `bg_surface_hover` (or `rail_hover_bg` on inactive rail icons); what throws something away `status_error_soft`; a field gets an edge instead, for its fill says that one types there |
| Pressed | The fill as at rest, and an outline in `accent`: `1 pt` where there is a hairline at rest (`.Secondary`, `in_well`, the chosen tab, the command bar), `2 pt` on everything else. `ui` changes the colour of an edge with the state, not its width |
| On the keyboard | The same as pressed: `ui` has one set of colours for both. The outline takes no room, so nothing moves |
| Chosen | `accent_soft` behind `text_primary`, also under the pointer |
| Off | Words in `text_disabled` (>= 3.0:1). `.Primary`, `.Secondary`, and `in_well` buttons keep a `1 pt` `border_subtle` hairline so disabled controls never dissolve into wells |

What is filled with a strong colour (the main button, Play) draws back from the `2 pt` outer outline, which would not be seen on it. What it stands on is seen between the two.

## Letters

**Hanken Grotesk** (`Regular`, `Medium`, `SemiBold`, `Bold` in slots `FACE_TEXT..FACE_TEXT_BOLD`) is bundled for all UI chrome (`kit.sans`, `kit.font_ui`, `font_body`, `font_small`, `font_name`), with tabular numerals baked in (`kit.numbers`). **Piazzolla Medium** (`FACE_DISPLAY`, `kit.font_display(size_pt)`) is bundled for editorial display titles at `>= 18 pt` only (Zonda wordmark and Start Screen headline). Text is 13, small text 12, and nothing is below 11. `kit.mono_tabular` only for code.

Never use the system's typeface, as `ui.Font.sized` with a `ui.FACE_*` does: on Ubuntu it is DejaVu Sans, which is wider, and words get cut off (#282). `contrast_tests.blood` finds such words. A test that opens a window of its own calls `Shell.dress` first, as the app does, or it measures in the system's typeface.

Side panes are narrow and Spanish is longer than English. Use `line` for what may be cut and `unbroken` for what may not, and measure instead of guessing.

A value that can only be read, like a size or a path, is a `zonda_ui.readout`: it looks like a `line`, and can be selected and copied whole. Longer text is `kit.selectable_text`.

## Controls

| Use | For |
|---|---|
| `kit.button_primary` | The one main action of a region (flat Matte Ruby `accent`, no glass sheen or bevel, with `2 pt` outer focus/press ring) |
| `kit.button_secondary` | Other actions that need to be seen; set `in_well: true` inside recessed wells or on the bare stage (`Safe Zones`, `Open a folder`) so Light mode lifts to `bg_surface` (`#FFFEFB`) with a crisp `1 pt` hairline |
| `kit.button_quiet` | Actions beside a heading or in a row |
| `kit.button_danger` | What can't be undone |
| `kit.icon_button` | A button with an icon, where a word has no room or everyone knows the icon. `in_row` for one in a row, `in_well` inside a recessed well, and `is_seen: false` while nobody is there |
| `kit.tab_bar` | Recessed segmented control (`well_style` track, `TAB_H = CONTROL_MD`) with a flat matte active thumb (`bg_surface_raised` Dark / `bg_surface` Light + `1 pt` hairline) where an in-panel sub-switcher is needed |
| `kit.section_heading` | Calm `font_small_medium()` + `text_secondary` heading with optional count and trailing action |
| `kit.list_row`, `kit.row` | Anything chosen from a list; `row` for one that holds something else than words |
| `kit.row_style`, `button_style`, `bare_style` | The look of a box that a panel has to fill itself: a row that is dragged or has buttons of its own, a button that holds more than words, a picture or a slider that is pressed |
| `kit.text_field` with `zonda_ui.field_keys`, or `zonda_ui.line_field` | One line to type, with Enter and with Ctrl+Z kept from the project |
| `kit.chip`, `kit.badge` | A small choice that is on or off; a word about a state, which can't be pressed |
| `kit.popover`, `kit.menu` | What opens beside a control |
| `kit.drawer`, `kit.dialog` | What needs the whole attention |

- Words, not icons (`kit.Icon` has all there are), except the outer activity rails (18 px line icons with accessible labels and tooltips), arrows for "opens"/"folds", play, settings, and close.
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
