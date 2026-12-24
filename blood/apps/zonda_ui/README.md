# `zonda_ui`: Zonda's window

A port of `crates/zonda-ui`. So far it holds the frame (top bar, three panes, splitters, shortcuts, language, the connection to `zondad`) and a folder for each panel. Panels still to come show a `stub-…` that names their ticket.

| File | Holds |
|---|---|
| `shell.blood` | The window's state and what each message does |
| `frame.blood` | What is drawn, and where each panel's view goes |
| `slots.blood` | All panels wired in, `stub` |
| `desk.blood` | What panels share: `Desk`, `Ask`, `Event`, `Out` |
| `bridge.blood` | The thread that talks to `zondad` |
| `widgets.blood` | Small pieces that `apps/kit` lacks |
| `launch.blood`, `main.blood` | Command line, window, headless run |

## Panels

To fill one in, change only its folder, `panels/NAME/`. The frame already draws it, hands it its messages and tells it what happens. `panels/projects/panel.blood` is the example.

```blood
pub struct State { name: str = "" }          // every field needs a default
pub enum Msg { Name(str), Create }

pub fn view(mut v: ui.View<Msg>, s: State, desk: zonda_ui.Desk)
pub fn on(mut s: State, msg: Msg, desk: zonda_ui.Desk, mut out: zonda_ui.Out, mut cmds: ui.Cmds<zonda_ui.Msg>)
pub fn hear(mut s: State, event: zonda_ui.Event, desk: zonda_ui.Desk, mut out: zonda_ui.Out)
```

- **State** holds only what no one else needs. The project (`desk.mirror`), the selection (`desk.layout.selection`), language, theme and connection are in the `Desk`, which panels can read but not change.
- **`view`** draws. Texts come from `desk.say("key")`. Name each widget with `probe.name` and the key it has in Rust (ADR 0006).
- **`on`** gets the panel's own messages. To change anything outside the panel, it asks: `out.ask(.SelectLayer(..))`, `out.ask(.Edit { tag, transaction })`, `out.call_project(desk, tag, route, body)`.
- **`hear`** gets the answers under the same `tag` (`.Answer`, `.Refused`, `.Picked`), and what concerns everyone (`.ProjectChanged`, `.Synced`, `.Live`, …). Drop what belongs to the old project on `.ProjectChanged`, and what you wait for on `.Disconnected`.

Good to know:

- The stubs' `State` and `Msg` are `@derive(Copy)`. Remove that once they hold a `str` or a `Vec`.
- Never block. Requests run on another thread. For something later, use `cmds.after(ns, zonda_ui.from_layers(.Tick))`.
- A panel's shortcuts are `v.key(..)` in its view, so they work only while it is drawn. A drawer blocks the keys of what lies below it. The frame's own shortcuts are in `shortcuts` in `frame.blood`.
- Drawers use `kit.drawer`, which closes on Escape. Its close message must `out.ask(.Close)`.
- After a text field of your own, call `keep_undo_keys`, or Ctrl+Z also undoes the project. `quiet_field` does it for you.
- Also call `tell_typing` after every text field outside of the drawers and the palette: a plain Space plays a reel, and a plain B is a shortcut while the canvas compares a chat turn. `quiet_field` does this too. A field that goes away while it has the keyboard says nothing, so its panel must then ask `.Typing(false)` itself.
- Whatever changes the project ends that comparison by itself. For a change that isn't sent yet, such as typing in a copy doc, ask `.UncoverCanvas(.Compare)`. The player tells it the time with `.PlayheadAt`.
- There is one playhead, the player's, and `desk.playhead` is a copy of it. To move it, ask `.Seek`. While a reel plays, the window is not built anew: the player's `follow` changes the clock, the frame number and the playhead's lines in the frame that was built last. What else has to move with the playhead belongs there.
- `v.on_click` and `v.describe` apply to the last widget declared, so call them first thing inside a container.
- `View.text` breaks words over lines where there is little room. Use `line` (ends in "…") or `unbroken` for labels, and `pane_widths` for the room there is.
- A new package dependency goes into `package.blood`, the one file that two panel tickets may both have to change.

### Slots

| Folder | Ticket | Stub | Where |
|---|---|---|---|
| `projects` | U1 | `stub-projects-deliverables` | `projects-switcher-panel` (done); `resource-slot-deliverables-body` |
| `layers` | U2 | `stub-layers` | `resource-slot-layers-body` |
| `media` | U15 | `stub-media` | `resource-slot-media-body` |
| `presets` | U19 | `stub-presets` | `resource-slot-brand-presets-body` |
| `skills` | U20 | `stub-skills` | `resource-slot-skills-body` |
| `canvas` | U3, U4, U14 | `stub-canvas`, `stub-slide-strip` | `slot-canvas-viewport`; below it for a still composition |
| `player` | U8 | `stub-player`, `stub-video-hud` | `slot-video-transport`: the transport; `slot-canvas-viewport`: the film, below the comparison, and the line below it. Only for a timed composition |
| `timeline` | U6, U7 | `stub-timeline` | `slot-video-transport`, below the player: the edit buttons, the ruler and the lanes |
| `mask` | U23 | `stub-mask` | over the canvas pane (Ctrl+Shift+M) |
| `compare` | U18 | done | `view_bar` below the canvas's own bar and `view_overlay` over its picture, both drawn by `panels/canvas/view.blood` |
| `chat` | U9, U9b, U10 | `stub-chat`, `stub-chat-composer` | `slot-chat-acp-body`, `slot-chat-composer`; `view_banner` below the tabs; `waits_for_answer` marks the tab |
| `inspector` | U5 | `stub-inspector` | `slot-chat-content`, tab Inspector |
| `copy_docs` | U11 | `stub-copy-docs` | `slot-chat-content`, tab Copy Doc; `view_drafts` when no project is open |
| `transcript` | U12 | `stub-transcript` | `slot-chat-content`, tab Transcript |
| `export` | U13 | `stub-export-drawer` | over the window (Ctrl+E) |
| `palette` | U16 | `stub-command-palette` | over the window (Ctrl+Shift+P) |
| `time_travel` | U17 | `stub-time-travel-drawer` | over the window (Ctrl+Shift+H) |
| `providers` | U21 | `stub-providers-drawer` | over the window (Ctrl+Shift+K); `view_chip` in the top bar |
| `generate` | U22 | `stub-generate-drawer` | over the window (Ctrl+Shift+G, Ctrl+Shift+V) |

## Checking

From `blood/`:

```sh
tools/blood check zonda_ui && tools/blood lint zonda_ui
ZONDA_DAEMON_BIN=/path/to/zondad tools/blood test apps/zonda_ui
```

Without `zondad`, the tests in `live_tests.blood` print "skipped" and pass. With Blood's own `zondad`, give them the mock agent that does without brand kits (#214): `ZONDA_MOCK_ACP_BIN=$PWD/tools/x2/mock_tools/mock_acp_left_out.py X2_FROZEN_MOCK_ACP=$bin/zonda-mock-acp`.

Against the Rust window, for both languages and layouts:

```sh
tools/compare-ui apps/zonda_ui/flows/frame.json --app zonda_ui.main --place 13 --size 17 \
  --accept apps/zonda_ui/flows/frame.accepted.json \
  -- --locale es --layout editor-first --project "$PWD/apps/zonda_ui/flows/project"
```

`compare.json` needs a project with a chat turn in it. Make one with the mock agent, in a copy, and give both windows that copy:

```sh
bin=${CARGO_TARGET_DIR:-$HOME/.cache/zonda/harness/target}/debug; dir=$(mktemp -d)
export ZONDA_DAEMON_BIN=$bin/zondad ZONDA_MOCK_ACP_BIN=$bin/zonda-mock-acp
cp -r apps/zonda_ui/flows/compare-project "$dir/project"
$bin/zonda-ui --script apps/zonda_ui/flows/compare-seed.json --snap "$dir/seed.png" -- \
  --runtime-dir "$dir/run" --config-dir "$dir/config" --projects-dir "$dir/projects" --project "$dir/project" \
  --chat-profile mock --chat-thread thread-diff --chat-prompt "[mcp-edit] Update slide title and launch copy"
tools/compare-ui apps/zonda_ui/flows/compare.json --app zonda_ui.main --place 13 --size 17 \
  --accept apps/zonda_ui/flows/compare.accepted.json \
  -- --project "$dir/project" --chat-profile mock --chat-thread thread-diff
```

For Spanish add `--locale es` and use `compare.es.accepted.json`. The lists are for the end of the flow; in between, with `--tree-at`, only the focus and the pointer differ (`viewport-compare-divider`, `viewport-compare-toggle-btn`, `btn-viewport-safe-zones`). Stop the daemon of `$dir/run` afterwards.

Some flows need a project of their own. `layers.json` needs `flows/safe-zones-project` (a still poster, layers `layer-headline-ok` and `layer-headline-overflow`), and `layers-timed.json` needs `flows/timeline-project` (a reel). Run each for English and for Spanish (`--locale es` and the `.es.accepted.json` list), with `--place 13 --size 17`:

```sh
tools/compare-ui apps/zonda_ui/flows/layers.json --app zonda_ui.main --place 13 --size 17 \
  --accept apps/zonda_ui/flows/layers.accepted.json \
  -- --project "$PWD/apps/zonda_ui/flows/safe-zones-project"
```

`no-project.json` runs without `--project` and has its own accepted list. `switch.json` takes the list of `frame.json`, plus `--tree-at 1.3,1.7,2.1,2.5,2.9`.

- The tolerances (13 points of place, 17 of size) are for the font: Rust carries Inter, `ui` uses the system's.
- An accepted list names each widget that Rust has and we don't yet, with its ticket. **When a panel is done, delete its entries**, so that `compare-ui` checks it.
