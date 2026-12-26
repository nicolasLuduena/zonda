# `zonda_ui`: Zonda's window

The frame (top bar with the command bar, three panes, shortcuts, language, the connection to `zondad`) and a folder for each panel. How it looks and which words it uses: [`docs/design/ui-style.md`](../../docs/design/ui-style.md).

| File | Holds |
|---|---|
| `shell.blood` | The window's state and what each message does |
| `frame.blood` | What is drawn, and where each panel's view goes |
| `slots.blood` | All panels wired in |
| `desk.blood` | What panels share: `Desk`, `Ask`, `Event`, `Out` |
| `bridge.blood` | The thread that talks to `zondad` |
| `widgets.blood`, `signs.blood` | Small pieces that `apps/kit` lacks, and the small signs with their buttons |
| `pictures.blood` | The thread that makes the small pictures of outputs and files, kept until what they show changes or the window gives them back. A file without a picture (`Nothing`) can be used like any other; only one whose content can't be read (`Unreadable`) can't |
| `launch.blood`, `main.blood` | Command line, window, headless run |

## The window

```
name ▾  Undo  Redo   [ command bar                ]   Versions  Export     60 high
┌ Project Media Brand ┐                          ┌ Chat Edit Caption … ┐
│ outputs, layers     │   canvas, on the stage   │ the chosen tab      │
│                     │ ┌ pages, or player and ┐ │                     │
└─────────────────────┘ └ timeline ────────────┘ └─────────────────────┘
```

`pkg/layout` holds the widths, the tabs and whether the left pane is open; `frame.blood` only draws them.

- **Widths.** Ask `pane_widths(v, desk)` for the room there is. Never assume a width: the sides start at 236 and 316 and can be dragged. A closed left pane is 0 wide.
- **Left pane.** `Ctrl+B` closes and opens it. It starts closed in a window narrower than 980, until somebody opens it.
- **Right pane.** Picking a layer or a clip shows Edit. Letting it go returns to the tab from before, unless a tab was chosen by hand meanwhile (`Shell.follow_pick`). A panel only changes the selection; the tab follows.
- **Bringing a panel up.** Ask `.ShowSection(..)` or `.ShowTab(..)`, and let the shell find the place and open the left pane.
- **Canvas height.** `stage_place` says where the canvas starts and how high it is. It moves down while the command bar's menu is open, so the menu never covers the picture. Whatever is placed over the canvas from outside (the film) takes its place from there too.
- **`slot-brand`** is an empty place, waiting for brand kits (#214).

## The command bar

`panels/palette` is the bar while it is open. The frame draws the closed one. `Ctrl+K`, `Ctrl+Shift+P` or `/` outside of a text field opens it; `.OpenBar(.Projects)` opens it with one scope only.

- The daemon's commands come from `/v1/commands`. The window's own rows are in `items.blood` and `bar_items.blood`: what acts on the picked layer or clip, the ways into a scope, the places, and "ask your AI".
- To add rows from a panel, call `set_extra_items("your-name", items)` on the palette's state. A `PaletteItem` has a title, a `category` (its group), an action and, if it belongs to one scope, a `scope`. `pinned: true` keeps it below the matches whatever is typed.
- **`point: Option<Ask>`** is what pointing at the row asks for, by pointer or by arrow key. Leave it `.None` unless the row can show its result without changing the project.
- An action that isn't a daemon command needs a case in `PaletteAction` and in `panel.blood`.

## Panels

A panel lives in its folder, `panels/NAME/`. The frame draws it, hands it its messages and tells it what happens. `panels/projects/panel.blood` is a small one to copy from.

```blood
pub struct State { name: str = "" }          // every field needs a default
pub enum Msg { Name(str), Create }

pub fn view(mut v: ui.View<Msg>, s: State, desk: zonda_ui.Desk)
pub fn on(mut s: State, msg: Msg, desk: zonda_ui.Desk, mut out: zonda_ui.Out, mut cmds: ui.Cmds<zonda_ui.Msg>)
pub fn hear(mut s: State, event: zonda_ui.Event, desk: zonda_ui.Desk, mut out: zonda_ui.Out)
```

- **State** holds only what no one else needs. The project (`desk.mirror`), the selection (`desk.layout.selection`), language, theme and connection are in the `Desk`, which panels can read but not change.
- **`view`** draws. Texts come from `desk.say("key")`. Name each widget with `probe.name` (ADR 0006): tests and scripts find it by that name, so keep it when the look changes.
- **`on`** gets the panel's own messages. To change anything outside the panel, it asks: `out.ask(.SelectLayer(..))`, `out.ask(.Edit { tag, transaction })`, `out.call_project(desk, tag, route, body)`.
- **`hear`** gets the answers under the same `tag` (`.Answer`, `.Refused`, `.Picked`), and what concerns everyone (`.ProjectChanged`, `.Synced`, `.Live`, …). Drop what belongs to the old project on `.ProjectChanged`, and what you wait for on `.Disconnected`.

Good to know:

- Never block. Requests run on another thread. For something later, use `cmds.after(ns, zonda_ui.from_layers(.Tick))`.
- A panel's shortcuts are `v.key(..)` in its view, so they work only while it is drawn. Space presses a button that Tab went to, and is a shortcut after a press with the pointer. A drawer blocks the keys of what lies below it. The frame's own shortcuts are in `shortcuts` in `frame.blood`.
- Escape is bound once, in `frame.blood`, and `Shell.escape` says in which order it ends, closes, leaves or lets go. Don't bind it in a panel: a drawer or a field with something to clear first gets its own close message from there.
- **Following the pointer.** What pointing or focus reveals isn't heard with `v.on_input`, which draws the window anew at every move. `Shell.follow` looks once before each frame at what is under the pointer and what has the keyboard, and tells the panels only when that is another thing. A place it has to know goes into `Shell.watched`. In a `probe.Stage` a test calls `zonda_ui.look` for it.
- **Previews and the frame.** `desk.preview` is changed only by `Shell.set_preview`, which makes the window draw anew. A preview belongs to the place in the window that it was asked from (`PreviewPlace`) and ends when that is gone or covered, so no panel has to end it for that. When an edit keeps exactly what a preview showed, `desk.kept_picture` holds that picture on the canvas until the real one is drawn or the edit is refused. It is no preview: ask `desk.is_previewing()` for that, and `desk.shows_preview_picture()` for whose picture it is.
- A long list draws only the rows near the visible part: `rows_in_sight`, with `desk.seen`.
- What has `v.on_drag` hears no click of the pointer. Take an `.End` without a move as the press, and keep `on_click` for the keyboard. When the project, a drawer or a lost connection ends a drag, remember that the button is still down: the rest of that press does nothing.
- Text that someone may want to copy, such as an answer or an error, uses `kit.selectable_text` or `kit.selectable_markdown`; an error uses `zonda_ui.banner`. Give the panel a `Text(kit.TextAct)` message and pass it on with `out.answer_text`. There is one selection in the window, in `desk.text`, and Escape forgets it before it lets go of a clip or layer.
- Drawers use `kit.drawer`. Its close message must `out.ask(.Close)`.
- `ui` gives the wheel only to the topmost `on_input` under the pointer. A row in a list that listens to the wheel has to send it on itself.
- After a text field of your own, call `keep_undo_keys`, or Ctrl+Z also undoes the project. `quiet_field` does it for you.
- Also call `tell_typing` after every text field outside of the drawers and the palette: a plain Space plays a reel, `/` opens the command bar, and a plain B is a shortcut while the canvas compares a chat turn. `quiet_field` does this too. A field that goes away while it has the keyboard says nothing, so its panel must then ask `.Typing(false)` itself.
- Whatever changes the project ends that comparison by itself. For a change that isn't sent yet, such as typing in a copy doc, ask `.UncoverCanvas(.Compare)`. The player tells it the time with `.PlayheadAt`.
- There is one playhead, the player's, and `desk.playhead` is a copy of it. To move it, ask `.Seek`. While a reel plays, the window is not built anew: the player's `follow` changes the clock, the slider and the playhead's lines in the frame that was built last. What else has to move with the playhead belongs there.
- `v.on_click` and `v.describe` apply to the last widget declared, so call them first thing inside a container. `v.on_input` is different: it applies to the last box that was closed, and first thing inside a container it does nothing. Don't put it on what scrolls, for it makes the window draw anew at every turn of the wheel; `v.on_drag` with `.Start` tells of a press without that. The timeline's lanes need it, to zoom under the pointer: for them `is_wheel_elsewhere` in `frame.blood` leaves the other panes out of that extra drawing.
- `View.text` breaks words over lines where there is little room. Use `line` (ends in "…") or `unbroken` for labels, and `pane_widths` for the room there is.
- A new package dependency goes into `package.blood`, the one file that two panel tickets may both have to change.

### What the window remembers

Light or dark, the panes' widths and the volume are in `<config dir>/window.json` (`window_settings.blood`). The shell writes it after a change, never while a splitter or the volume is held; a window always starts with its sound on; `--look` wins and isn't written. A missing or broken file gives the default. The drafts of copy docs have their own journal.

### Where each panel is

| Folder | Where |
|---|---|
| `projects` | left, Project: the outputs (`resource-slot-deliverables-body`); `view_menu` over the window for New and for each output |
| `layers` | left, Project, below the outputs (`resource-slot-layers-body`) |
| `media` | left, Media (`resource-slot-media-body`); `view_menu` and `view_dragged` over the window; the tab counts missing files. `place.blood` builds the one transaction that pressing and dropping a file share; `dragged.blood` draws a dragged file over the canvas, where that will put it, without asking anybody |
| `presets` | right, Edit, while nothing is picked |
| `inspector` | right, Edit |
| `chat` | right, Chat: `view`, `view_composer` at the foot, `view_banner` below the tabs; `waits_for_answer` marks the tab |
| `skills` | over the message box (`skills-popover`), from the button `btn-composer-skills` |
| `copy_docs` | right, Caption; `view_drafts` when no project is open |
| `transcript` | right, Transcript, only for what runs in time. Picked words are cut or kept with two buttons; Shift+click or Shift+Enter picks up to a word, Escape picks none |
| `canvas` | the middle (`slot-canvas-viewport`), and `view_strip` below it for a still composition |
| `player` | `slot-video-transport`, below the canvas; `view_hud` over the canvas, in Developer Mode only; the film below the comparison. Only for a timed composition. `room_for` in `view.blood` says what gives way when the middle is narrow |
| `timeline` | `slot-video-transport`, below the player. What a clip allows comes from `clip_edits`, for its own buttons and for the command bar; the buttons are signs where the words don't fit; which part of the film shows is `scale.blood` |
| `mask` | over the canvas pane (Ctrl+Shift+M) |
| `compare` | `view_bar` and `view_overlay`, both drawn by `panels/canvas/view.blood` |
| `palette` | the command bar's menu, over the window (Ctrl+K) |
| `export` | over the window (Ctrl+E). Every export is a new file: the daemon picks the name. What a program says went wrong gets a sentence of its own in `words.blood` |
| `time_travel` | over the window (Ctrl+Shift+H) |
| `providers` | over the window (Ctrl+Shift+K); `view_chip` in the top bar |
| `generate` | over the window (Ctrl+Shift+G, Ctrl+Shift+V) |

## Checking

From the repository root:

```sh
tools/blood check apps/zonda_ui
tools/blood build zondad.main -o out/zondad && tools/blood build mock_acp.main -o out/zonda-mock-acp
ZONDA_DAEMON_BIN=$PWD/out/zondad ZONDA_MOCK_ACP_BIN=$PWD/out/zonda-mock-acp tools/blood test apps/zonda_ui
```

Without `zondad`, the live tests print "skipped" and pass. In a `probe.Stage`, `zonda_ui.TO_SPANISH` switches the language from the command bar.

To see the window without a screen, in both looks and at both sizes, with folders of your own so that nothing touches the real ones:

```sh
tools/blood build zonda_ui.main -o out/zonda_ui
out/zonda_ui --size 1440x900 --snap out/a.png --tree out/a.json --at 1.2 -- \
  --runtime-dir "$dir/run" --config-dir "$dir/config" --projects-dir "$dir/projects" --project "$dir/projects/NAME" --look light --locale es
```

`warnings` in the tree must be empty: each one is text that is cut or a box that sticks out. Look at 1440x900 and 860x560. Stop the daemon of `$dir/run` afterwards, by the `pid` in its `daemon.json`.
