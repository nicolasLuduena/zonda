# Zonda UI style

How `zonda-ui` looks, and why. The brief behind it: reduce pointless text, no rounded corners,
no transparent button backgrounds, no boxes that only group, and every colour and line must mean
something.

Finished examples to copy from:

- `crates/zonda-ui/src/theme.rs`: every colour, each with one meaning.
- `crates/zonda-ui/src/deliverables_view.rs`: a sidebar panel (input, buttons, list rows, plain-text kind label, empty state).
- `crates/zonda-ui/src/chat_view.rs`: segmented choices, quiet buttons, a banner, a composer.
- `crates/zonda-ui/src/shell.rs`, `view_resource_sections` and `view_slide_strip`: section rows and list rows.

To see a change without opening the app, use `scripts/ui-snap.sh` (see the header of that file).

## Colour

Colours come only from `DirectionCTheme` tokens. The accents are the
[Japan palette](https://colorschemes.net/palettes/japan-color-palette); the neutrals are a warm ink.

| Token | Hex | Meaning |
|---|---|---|
| `accent_amber` | `#E7A43B` | The one primary action in a region, and "this is selected" |
| `status_ok` | `#8CB8C5` | Done, healthy, success; the Static kind |
| `accent_rose` | `#D0839A` | The Timed kind |
| `accent_blush` | `#DDB1B1` | Words written by a person (prompts, captions, named snapshots) |
| `status_error` | `#E72222` | Errors and destructive actions, nothing else |
| `bg_canvas` | `#131112` | The page behind content and the preview |
| `bg_surface` | `#1B1819` | Bars, the sidebar, drawers and dialogs |
| `bg_surface_raised` | `#262223` | Secondary buttons and the selected row |
| `bg_surface_hover` | `#322D2E` | Hover on anything pressable that is not amber |
| `bg_input` | `#0F0D0E` | Text inputs and wells for preformatted text |
| `border_subtle`, `border_strong` | `#2E292A`, `#4A4344` | Hairlines between regions; outline of a swatch or thumbnail |
| `text_primary`, `text_secondary`, `text_muted` | `#F3ECEA`, `#B5AAAA`, `#81777A` | Content; supporting text; labels and disabled |

Each accent has a `_soft` variant, an opaque tint used only as a banner fill.

- Every token is opaque. No `.alpha(…)` and no hard-coded `Color::srgb(…)`, except a modal
  backdrop scrim and colours that mirror document data (page backgrounds, safe-zone guides,
  brand swatches).
- At most one amber-filled button is visible in a region. If two things want amber, one of them
  is not the primary action.

## Shape

- Corners are square. There is no `.radius(…)` in the crate.
- No box that only groups. A fill is allowed on inputs, buttons, the selected row, banners,
  thumbnails and media wells, and the panel of a drawer or dialog. Group with spacing instead.
- Borders are `border_sides` hairlines in `border_subtle` that separate two regions (a header
  from its body, a drawer from the page), plus the tab edge below. No full outline, except
  around a colour swatch or thumbnail.
- A filled child paints over its parent's border. When a row of filled children sits on a
  hairline, each child draws its own share of it (see the chat tabs).

## Controls

Buttons never have a border and never a tinted `_soft` fill.

| Kind | Fill | Hover | Text |
|---|---|---|---|
| Primary | `accent_amber` | `accent_amber_hover` | `accent_amber_ink`, weight 600 |
| Secondary | `bg_surface_raised` | `bg_surface_hover` | `text_primary` (`status_error` if destructive) |
| Quiet | the parent's background | `bg_surface_hover` | `text_secondary` |
| Disabled | the parent's background | none | `text_muted` |
| Segment or toggle, selected | `bg_surface_raised` | `bg_surface_hover` | `accent_amber` |
| Segment or toggle, unselected | the parent's background | `bg_surface_hover` | `text_secondary` |

- Inputs are a `bg_input` well with no border on `bg_surface`, and a `bg_surface` well on `bg_canvas`.
- List rows: the selected row is `bg_surface_raised`, and that fill is the whole selection
  mark. No coloured stripe down the left of a row, a card or a banner.
- Tabs: the selected tab has a 2px `accent_amber` bottom edge.
- Badges, pills and chips that only label something are plain text in the meaning colour. No
  fill, no border, no leading dot.
- Banners: a `_soft` fill in the status colour (`status_error_soft`, `status_ok_soft`, or
  `accent_amber_soft` for a warning). Banner text is `text_primary`.
- A question from the agent ("Allow Claude Code to do this?") is an `accent_amber_soft` banner
  on the chat composer, the one banner that holds buttons. Its answers keep the agent's order.
  The first `Allow` is the primary button, unless the agent lists a refusal first: that is how
  an agent marks a risky request, and then no answer is highlighted.
- A meter or progress bar is a neutral track with a fill in the meaning colour.

## Type and spacing

- Sans 12 to 12.5 for content, 11 to 11.5 for supporting text. Small headings are sans 11,
  weight 600, `text_muted`, sentence case, no letter-spacing.
- Mono (`DirectionCTheme::mono_tabular`) only for numbers, timecodes, paths and ids, at 10.5 to
  11. The exceptions are preformatted tool payloads and the safe-zone caption, which are smaller
  because they must fit a fixed box.
- 4 between tightly related controls, 8 inside a group, 12 to 14 between groups. Controls are 24
  to 28 high.

## Words

- Remove a subtitle or hint that restates its heading, and a heading that restates the panel it
  sits in. If the removed text named a region, keep it as that region's `.label(…)` for
  assistive technology.
- A healthy state says nothing. Status earns visible text only when the user can act on it.
  The exception is the chat agent: one word beside the choice says whether it can be reached
  (`Connecting…`, `Ready`, `Not installed`, `Installing…`, `Not responding`), because picking
  an agent starts a program that may not be there. A missing agent offers `Install`; nothing is
  downloaded until that is pressed.
- Empty states are one plain sentence saying what is missing and what to do.
- Tooltips say what the control does in the user's terms. No `zondad`, `ACP`, `transaction` or
  refresh rates.
- Use the terms in `GLOSSARY.md` (Deliverable, Composition, Smart Media, Copy Doc, Snapshot).
- All copy lives in `crates/zonda-ui/locales/{en,es}/shell.ftl`. `scripts/ftl-set.py` updates a
  key in both at once.
- Nothing is drawn over the preview picture. Captions for it (video status, the safe-zone legend)
  sit in the margin above or the line below.

## What the acceptance tests pin

Restyle freely, but these are read by frozen tests:

- Element `.key(…)` strings, including keys built with `format!`. An element that must stay but
  should not draw can be zero-size.
- Visible text that comes from a Fluent lookup with arguments (counts, names, timecodes) and
  status words.
- The exact video status strings (`PAUSED`, `YUV420P · Frame 0000`, `120Hz · 60 fps`).
- Toggling safe-zone guides must not resize or move the preview.
- Snapshot goldens in `tests/snapshots/`. Most regenerate with `ZONDA_UPDATE_GOLDENS=1`; five
  tests have no update switch (`acceptance_headless_shell`, `acceptance_workspace_layout`,
  `acceptance_headless_command_palette`, `acceptance_canvas_layer_manipulation`,
  `acceptance_canvas_viewport_and_slide_strip`).
