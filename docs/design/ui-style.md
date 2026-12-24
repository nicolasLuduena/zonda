# Zonda UI style

How Zonda's window looks, and why. The design itself is `docs/design/workbench-spec.md`; this is what to follow when building a panel. The values live in `apps/kit/theme.blood`, and `apps/kit_gallery` shows every piece in both looks.

The idea: a quiet workbench. The picture is the only loud thing on screen, panes float around it on a plain stage, and words say what things do.

## Colour

Take colours only from `desk.theme`. Every token is opaque, has one job, and exists in the dark and the light look. `kit_tests.blood` checks that each pair that carries words has a contrast of at least 4.5 to 1, and `zonda_ui`'s `contrast_tests.blood` measures every word in the window, at rest and under the pointer. Show new states there.

| Token | Its job |
|---|---|
| `bg_canvas` | The stage: what the panes float on |
| `bg_surface` | A pane, a menu, a dialog |
| `bg_surface_raised` | A button, the chosen tab |
| `bg_surface_hover` | Whatever the pointer is over |
| `bg_input` | What you type into |
| `accent`, `accent_ink` | The one main action, and letters on it; where the keyboard is |
| `accent_soft` | Behind the chosen row |
| `text_primary`, `text_secondary`, `text_muted` | Content; what matters less; hints and headings |
| `text_disabled` | Words on what can't be used now: 3 to 1 or more |
| `status_ok`, `status_warn`, `status_error` | Done; needs a look; failed or can't be undone. Each has a `_soft` for behind a message |
| `accent_rose`, `accent_blush` | Sound and captions on the timeline, nowhere else |

- One accent-filled button in a region at most. In the top bar it is Export.
- Never write a colour in a panel. The exception is what the document holds: page colours, swatches, safe zones.
- Don't check only the dark look.

## Shape and room

- Panes and whatever floats: `RADIUS_PANE` (16). What is pressed, typed into or chosen: `RADIUS_CONTROL` (10). Marks inside a control: `RADIUS_SMALL` (6). The command bar, Export and tabs are pills.
- Panes have no border and stand 10 apart. The gap is the splitter; it shows only under the pointer or the keyboard.
- Only what floats over the panes has a shadow (`kit.float_style`). A menu has no scrim; a dialog has one.
- No box that only groups. Use room: 4 between related controls, 8 inside a group, 12 to 16 between groups.
- Controls are 28 to 32 high, small ones inside a row 24.

## Letters

Instrument Sans comes with the app (`kit.sans`, or `kit.font_ui`, `font_body`, `font_small`, `font_name`). Text is 13, small text 12, and nothing is below 11. `kit.numbers` for numbers that change in place; `kit.mono_tabular` only for code.

Side panes are narrow and Spanish is longer than English. Use `line` for what may be cut and `unbroken` for what may not, and measure instead of guessing.

## Controls

| Use | For |
|---|---|
| `kit.button_primary` | The one main action of a region |
| `kit.button_secondary` | Other actions that need to be seen |
| `kit.button_quiet` | Actions beside a heading or in a row |
| `kit.button_danger` | What can't be undone |
| `kit.tab_bar` | Tabs of a pane |
| `kit.list_row` | Anything chosen from a list |
| `kit.popover`, `kit.menu` | What opens beside a control |
| `kit.drawer`, `kit.dialog` | What needs the whole attention |

- Words, not icons. An arrow for "opens" or "folds", play and close may be icons, each with a label and a tooltip.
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
