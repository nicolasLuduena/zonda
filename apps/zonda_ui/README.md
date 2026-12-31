# `zonda_ui`: Zonda's window

The frame (top bar with the command bar, three panes, shortcuts, language, the connection to `zondad`) and a folder for each panel. How it looks and which words it uses: [`docs/design/ui-style.md`](../../docs/design/ui-style.md).

| File | Holds |
|---|---|
| `shell.blood` | The window's state and what each message does |
| `frame.blood` | What is drawn, and where each panel's view goes |
| `rails.blood` | Draggable outer activity rails, drop-gap indicators, empty-rail drop zones, badges, and tooltips |
| `panes.blood` | Side-pane collapse/expand, view switching, and rail-aware cleanup |
| `slots.blood` | All panels wired in |
| `desk.blood` | What panels share: `Desk`, `Ask`, `Event`, `Out` |
| `choice.blood` | A choice that shows on pointing and is kept on pressing; the slider |
| `preview.blood` | When a preview begins and ends, and the thread that draws its picture |
| `facts.blood` | What is worked out from the whole project, once each time it changes; which rows of a long list to build |
| `times.blood` | When something happened, in words and in the person's own time |
| `bridge.blood` | The thread that talks to `zondad` |
| `widgets.blood` | Small pieces that `apps/kit` lacks |
| `pictures.blood` | The thread that makes the small pictures of outputs and files, kept until what they show changes or the window gives them back. A file without a picture (`Nothing`) can be used like any other; only one whose content can't be read (`Unreadable`) can't |
| `launch.blood`, `main.blood` | Command line, window, headless run |

## The window

```
≋  name ▾  Undo  Redo   [ Search, or ask for a change  Ctrl+K ]   Versions  ⚙  Export   52 high
┌┐ ┌ Project       New ┐                              ┌ Chat  Thread ▾     New ┐ ┌┐
││ │ Outputs           │      canvas, on the stage    │ conversation or        │ ││
││ │ Layers (26 pt)    │   ┌ pages, or player and ┐   │ inline thread list     │ ││
└┘ └───────────────────┘   └ timeline ────────────┘   └────────────────────────┘ └┘
42                                                                               42
```

`pkg/layout` holds the rail view order (`left_views`, `right_views`), active view per side, widths, and whether the side panes are open; `frame.blood` and `rails.blood` only draw them.

- **Outer activity rails.** Left defaults to `[Project, Media, Brand]` and right defaults to `[Chat, Edit, Caption, Transcript]` (`Transcript` for timed outputs only). Clicking an inactive icon opens/switches that side's pane; clicking the active icon collapses that side's pane. Dragging any icon (`> 5 px`) reorders within a rail or docks it onto the opposite rail (`Alt+Up/Down/Left/Right` for keyboard parity; `"Reset rail layout"` in the Command Palette restores defaults). An empty rail collapses to 0 pt and shows a faint edge drop zone while dragging so views can always be re-docked.
- **Widths.** Ask `pane_widths(v, desk)` or `pane_width_of(v, desk, view)` for the room there is. Never assume a width or a side: a rail holding any wide view (`Chat`, `Edit`, `Caption`, `Transcript`) defaults to 316 (min 280), while a rail holding only narrow views (`Project`, `Media`, `Brand`) defaults to 236 (min 220). A closed side pane is 0 wide.
- **Left pane.** `Ctrl+B` closes and opens it. It starts closed in a window narrower than 980, until somebody opens it.
- **Right pane.** `Ctrl+Shift+B` closes and opens it. Picking a layer or a clip opens `Edit` on whichever rail owns `Edit` (without reopening a collapsed pane), and letting it go returns to that rail's prior view unless chosen by hand meanwhile (`Shell.follow_pick`). A panel only changes the selection; the rail follows.
- **Locked and hidden layers.** Layers picks them too, so that Edit can unlock and show them, and they stay picked when they get locked or hidden. The canvas takes no hold of them: no handles, no pull, no press.
- **Bringing a panel up.** Ask `.ShowSection(..)` or `.ShowTab(..)`, and let the shell find the place and open the side pane it lives in.
- **Canvas height.** `stage_place` says where the canvas starts and how high it is. It moves down while the command bar's menu is open, so the menu never covers the picture. Whatever is placed over the canvas from outside (the film) takes its place from there too.
- **`slot-brand`** holds the Brand panel. Brand kits (#214) go above its colors.

## Pointing shows, pressing keeps

`choice.blood` holds the rule for every control that offers a choice. A `Choice` is a transaction with the words for it, and there is one function that builds it, for pointing and for pressing: `inspector.make`, `brand.make`, `presets.size_choice`, and `palette/points.blood` for the bar.

- `while_pointed(mut v, desk, on, off)` right after a control sends `on` when the pointer or Tab comes to it, and once more when it would do something else by now, not for each pixel. The panel answers with `out.point(choice)`, `off` with `.EndPreview`, and a press with `out.keep(choice)`. Without a pointer, as in a hex field or a slider, use `out.show(choice)`.
- **A panel ends no preview because it goes away.** `Shell.keep_preview` does: a preview belongs to the drawer, tab, pane, selection and control it came from, and ends with any of them. Escape ends one that shows before it does anything else.
- Build a choice from `desk.mirror`. Only what draws the picture reads `desk.shown()`.
- `zonda_ui.slider` shows each step of a pull and keeps the last as one change. Escape gives it up.
- `choices_tests.blood` points at each kind of choice and presses it, on a real daemon: the result must equal the preview, and one undo takes it back. Add a new kind of choice to its lists. `places_tests.blood` holds how previews, writing and Versions end.
- The preview's thread gets its GPU device as soon as choices are on the screen (`Shell.offers_choices`), so that the first one is as quick as the others. It also reads no logo: `panels/brand/logo.blood` has a thread for that.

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
- **Every frame builds the view anew**, so a view never goes through the whole project, reads a file or measures a long text. Put what comes from the whole project into `ProjectFacts` (`desk.facts`), and build only the `rows_on_screen` of a list that can get long, with `Shell.note_lists` telling the panel what shows.
- **`hear`** gets the answers under the same `tag` (`.Answer`, `.Refused`, `.Picked`, or `.Unpicked` when nothing was chosen), and what concerns everyone (`.ProjectChanged`, `.Synced`, `.Live`, …). Drop what belongs to the old project on `.ProjectChanged`, and what you wait for on `.Disconnected`.

Good to know:

- Never block. Requests run on another thread. For something later, use `cmds.after(ns, zonda_ui.from_layers(.Tick))`.
- A panel's shortcuts are `v.key(..)` in its view, so they work only while it is drawn. Space presses a button that Tab went to, and is a shortcut after a press with the pointer. A drawer blocks the keys of what lies below it. The frame's own shortcuts are in `shortcuts` in `frame.blood`.
- Escape is bound once, in `frame.blood`, and `Shell.escape` says in which order it ends, closes, leaves or lets go. Don't bind it in a panel: a drawer or a field with something to clear first gets its own close message from there.
- **Following the pointer.** What pointing or focus reveals isn't heard with `v.on_input`, which draws the window anew at every move. `Shell.follow` looks once before each frame at what is under the pointer and what has the keyboard, and tells the panels only when that is another thing. A place it has to know goes into `Shell.watched`. In a `probe.Stage` a test calls `zonda_ui.look` for it.
- **Previews and the frame.** `desk.preview` is changed only by `Shell.set_preview`, which makes the window draw anew. A preview belongs to the place in the window that it was asked from (`PreviewPlace`) and ends when that is gone or covered, so no panel has to end it for that. When an edit keeps exactly what a preview showed, `desk.kept_picture` holds that picture on the canvas until the real one is drawn or the edit is refused. It is no preview: ask `desk.is_previewing()` for that, and `desk.shows_preview_picture()` for whose picture it is.
- A long list draws only the rows near the visible part: `rows_in_sight`, with `desk.seen_layers` / `desk.seen_media`.
- What has `v.on_drag` hears no click of the pointer. Take an `.End` without a move as the press, and keep `on_click` for the keyboard. When the project, a drawer or a lost connection ends a drag, remember that the button is still down: the rest of that press does nothing.
- Text that someone may want to copy, such as an answer or an error, uses `kit.selectable_text` or `kit.selectable_markdown`; an error uses `zonda_ui.banner`. Give the panel a `Text(kit.TextAct)` message and pass it on with `out.answer_text`. There is one selection in the window, in `desk.text`, and Escape forgets it before it lets go of a clip or layer.
- Drawers use `kit.drawer`. Its close message must `out.ask(.Close)`.
- `ui` gives the wheel only to the topmost `on_input` under the pointer. A row in a list that listens to the wheel has to send it on itself.
- After a text field of your own, call `keep_undo_keys`, or Ctrl+Z also undoes the project. `line_field` and `field_keys` do it for you.
- Also call `tell_typing` after every text field outside of the drawers and the palette: a plain Space plays a reel, `/` opens the command bar, and a plain B is a shortcut while the canvas compares a chat turn. They do this too. When the field goes away or loses the keyboard in any other way, `Shell.note_scene` sees that, and `desk.typing` ends by itself.
- **Nobody's words are lost.** For a box with a few lines use `copy_docs.Writing`: it keeps the words when they can't be saved, and shows the other text to take when the project got one meanwhile. A panel with such a box has `finish_writing`, and `Shell.finish_writing` calls it before anything takes the box away: another tab, pane, pick or project, or closing the window.
- Say when something happened with `when_words` or `date_words`, never with a revision number or in UTC.
- Whatever changes the project ends that comparison by itself. For a change that isn't sent yet, such as typing in a copy doc, ask `.UncoverCanvas(.Compare)`. The player tells it the time with `.PlayheadAt`.
- There is one playhead, the player's, and `desk.playhead` is a copy of it. To move it, ask `.Seek`. While a reel plays, the window is not built anew: the player's `follow` changes the clock, the slider and the playhead's lines in the frame that was built last. What else has to move with the playhead belongs there.
- `v.on_click` and `v.describe` apply to the last widget declared, so call them first thing inside a container. `v.on_input` is different: it applies to the last box that was closed, and first thing inside a container it does nothing. Don't put it on what scrolls, for it makes the window draw anew at every turn of the wheel; `v.on_drag` with `.Start` tells of a press without that. The timeline's lanes need it, to zoom under the pointer: for them `is_wheel_elsewhere` in `frame.blood` leaves the other panes out of that extra drawing.
- `View.text` breaks words over lines where there is little room. Use `line` (ends in "…") or `unbroken` for labels, and `pane_widths` for the room there is.
- A new package dependency goes into `package.blood`, the one file that two panel tickets may both have to change.

### What the window remembers

Light or dark, the panes' widths, the rail view assignments (`left_views`, `right_views`), and the volume are in `<config dir>/window.json` (`window_settings.blood`). The shell writes it after a change, never while a splitter or the volume is held; a window always starts with its sound on; `--look` wins and isn't written. A missing, older, or malformed file falls back to validated defaults (deduplicating views, dropping unknown names, restoring missing views to their default rail). The drafts of copy docs have their own journal.

What holds for all projects and not for the window (where new ones go, when media is copied, whether files are followed, how long photos stay, how things rotate, where exports go, which versions are kept, from how many tokens on chats are compacted by themselves) is the daemon's: `preferences.json`, read and changed over `/v1/settings/preferences` (`panels/settings/storage.blood`, and `studio.blood` for the later ones). Panels read it in `desk.preferences`: it is asked for on connecting, and the settings say with `out.ask(.GoBy(now))` what the daemon answered since.

### Which AI answers

One AI answers for the whole window. `panels/connect` finds, connects and changes it, and everybody reads it in `desk.ai`. The panels tell each other about it with `out.ask(.Ai(wish))` and `.Ai(wish)` in `hear`; `Wish` says who sends what. What a person asks for while nobody can answer waits in `panels/chat/waiting.blood`, by project, and goes out as soon as somebody can. A call about an agent can take minutes: call it off with `out.ask(.CancelCall { tag })`, which also ends it at the daemon.

#### What becomes of a request

It reaches its AI once, or its text and files go back to the project and the chat that they were for. It keeps back only later requests for its own chat. `fate_tests.blood` checks this table.

While the AI works in a chat, what is sent there waits in `waiting.requests` too, and goes out when the turn is over, the oldest first. Ctrl+Enter (Cmd+Enter on macOS) and Steer put it in front of the others (`steers`) and end the turn that runs: `/v1/chats/cancel` with the `turn_id` of that turn, so that a cancel which comes too late ends no other. The message doesn't depend on the answer to that. It goes out when the turn is over, however it ended. A message that is still on its way isn't called off for this: the cancel follows once the daemon has it. Stop doesn't wait for that, because an agent can take long to start: it names no turn then (`blind_cancels`), and nothing goes out in that chat before it is answered. `waiting_tests.blood` and `interrupt_tests.blood` check this.

| | Waits for an AI, or for its turn (`waiting.requests`) | Waits for its project (the same, without `project_dir`) | Its chat is being made, or it is on its way (`sending`) | The AI has it (`waiting.taken`) |
|---|---|---|---|---|
| An AI is connected | goes out, one at a time for each chat | waits on | goes on, to the AI it was sent to | goes on |
| Its project is there | goes out if somebody can answer | now waits for an AI, or goes out | | |
| Another project is opened | waits until its own is open again | waits on | goes on; if it fails it waits there: in `unsent` for its chat, or in the draft of the project if it has none | goes on; its end is seen when its chat is opened |
| The daemon goes away | waits, and goes out once it is back | becomes a draft of the next project | holds up nothing any more; its answer still comes, as a rule that it failed | forgotten: the turn on screen says that it failed |
| The daemon refuses it, or it fails | | becomes a draft of the next project | back into the message box, after what stands there, once its chat is on screen | the turn says so |
| Nobody is signed in to its AI | waits | waits | the AI that it went to is checked | that AI is told to be signed out. It waits again if that one is in use, and else goes back into the message box |
| The turn before it in its chat is over | goes out, unless it is paused | | | |
| Stop, Remove, or Edit | Stop pauses it (`is_paused`): it goes out when it is sent by hand, also when its chat was still being made, and what steers goes out just the same. Remove: gone. Edit: back into the message box | not shown yet | while its chat is made: back into the message box, and the daemon forgets the empty chat (`discard_empty`). After that the daemon ends the turn; it is told again once it has the message, in case the cancel overtook it | the daemon ends the turn |
| The window closes | is in the message box of its project next time | is in the message box of the next project | as when it waits | |

While a chat is being compacted nothing goes out to it: Send can't be pressed, and what is asked for elsewhere waits as above. The daemon also compacts chats by itself, between two turns (`chat_compacting`, then `chat_compacted`, or `chat_compacting` with why it `failed`): `State.auto_compactions` has those chats, and those that could not be compacted until somebody dismisses that. When events were missed, none counts as being compacted any more. A message that reaches the daemon meanwhile waits there and goes to the new session. A message that is sent again after an overflow waits too when a turn has begun meanwhile.

While the daemon is away Send can't be pressed, and the text and the files stay in the message box. Reconnect above it, and Enter in it, ask the daemon for the list of chats, which brings it back. What the command bar asks for (`AskFor`) still goes out, or waits.

A question of an AI leaves the screen while its answer, or a cancel, is on its way (`held_permissions`). It comes back when that fails. When the daemon says that nobody waited for the answer, it is asked once more, and then no more.

#### Going back in a chat

Before and After of a turn go back at once when nothing came after it. Otherwise the turn first says what else is undone (`going_back`). Until the project changes again, the turn then says what happened and the undone ones are marked. A text that isn't saved stops both (`desk.has_unsaved_copy`). `nothing_lost_tests.blood` checks this and the two paragraphs above.

A daemon that died is looked for again by itself, after 1 s, 2 s, 4 s and so on up to every minute (`Comeback` in `bridge.blood`). One that was stopped removed its `daemon.json`, and stays stopped until something is asked of it.

A program that runs without a window looks for agents only with `--check-agents`. To see these states, use fake agents only, as `walk_tests.blood` does (`Lab.open_alone`): the real ones belong to somebody's account.

#### Each chat has a message box of its own

What is written, picked and attached stays with the chat on screen. `State.turn_page` in `waiting.blood` is the one place that sees another chat come on screen, whoever opened it: it puts the draft away under its project and chat (`DraftPlace`) and brings back the one of the chat that opened. A paste on its way goes into its own chat or nowhere. Files from the system's dialog go where the words of their message are by then (`Waiting.picking`), and one dialog is open at a time.

- What was written while no chat was open yet goes along to the first one.
- A new chat has an id before the daemon has made it. If it is never made, its draft waits for the next new chat. Several can be on their way at once (`State.starting`), each answered under a tag of its own. When another project is opened meanwhile, the draft is the project's and goes to the first chat that opens there.
- A message that failed beside a newer draft offers Retry while its chat is open; when that is left, its words join the draft.
- `chat_drafts.json` keeps the words of every draft by project and chat, but not the attachments. Version 1 had no chats: those drafts go to the first chat that opens in their project.
- The draft of a chat that the daemon no longer lists is forgotten.

`nothing_lost_tests.blood` checks this, and `flows/chat_drafts.desk` shows it in the real window.

### Where each panel is

| Folder | Where |
|---|---|
| `projects` | left, Project: the outputs (`resource-slot-deliverables-body`); `view_menu` over the window for New and for each output |
| `layers` | left, Project, below the outputs (`resource-slot-layers-body`) |
| `media` | left, Media (`resource-slot-media-body`); `view_menu` and `view_dragged` over the window; the tab counts missing files. `place.blood` builds the one transaction that pressing and dropping a file share; `dragged.blood` draws a dragged file over the canvas, where that will put it, without asking anybody |
| `brand` | left, Brand (`slot-brand`): the project's colors, fonts, logo and voice, which are its variables |
| `presets` | right, Edit, while nothing is picked |
| `inspector` | right, Edit |
| `chat` | right (by default), Chat: `view_header` (`Chat` title, inline `<Conversation Title> ▾` switcher, `New`), `view` (conversation or full date-grouped searchable thread list), `view_composer` at the foot, `view_banner` below the header; `waits_for_answer` adds an amber waiting dot on the Chat rail icon. Text gets into the message box only through `set_draft`, or `write_draft`, which adds it as one step of undo. Pasted images are numbered for each message, and `[Image 2]` in the words stands for the chip `Image 2`: `image_refs.blood` inserts, removes and renumbers those references, and what comes back into the box goes through `take_back_message`, so that none ever means another image. A question of the AI takes no press in its first half second (`mind_question`), and every answer shows all its words |
| `connect` | `view_block`, between the conversation and the message box; `view_menu`, behind the AI's button (`btn-composer-ai`); `view_start`, the whole window while no project is open |
| `skills` | over the message box (`skills-popover`), from the button `btn-composer-skills` |
| `copy_docs` | right, Caption; `view_drafts` when no project is open |
| `transcript` | right, Transcript, only for what runs in time. Picked words are cut or kept with two buttons; Shift+click or Shift+Enter picks up to a word, Escape picks none |
| `canvas` | the middle (`slot-canvas-viewport`), and `view_strip` below it for a still composition |
| `player` | `slot-video-transport`, below the canvas; `view_hud` over the canvas, in Developer Mode only; the film below the comparison. Only for a timed composition. `room_for` in `view.blood` says what gives way when the middle is narrow |
| `timeline` | `slot-video-transport`, below the player. What a clip allows comes from `clip_edits`, for its own buttons and for the command bar; the buttons are signs where the words don't fit; which part of the film shows is `scale.blood` |
| `mask` | over the canvas pane (Ctrl+Shift+M). The mask and its words stay until the daemon has taken the edit. What the brush covers is cut once per change (`State.keep_drawn`), never while drawing a frame |
| `compare` | `view_bar` and `view_overlay`, both drawn by `panels/canvas/view.blood` |
| `palette` | the command bar's menu, over the window (Ctrl+K) |
| `export` | over the window (Ctrl+E). Every export is a new file: the daemon picks the name. What a program says went wrong gets a sentence of its own in `words.blood`. Folder and quality are those of `desk.preferences` unless the drawer chooses others, which holds until it closes |
| `time_travel` | the versions, over the right side (Ctrl+Shift+H), leaving the canvas in view |
| `settings` | over the window (Ctrl+,), with a project and without one. A section is a case of `Section` in `model.blood`; what the search finds is in `entries` there, and the list of keys in `shortcuts`. While Canvas & Playback shows, `Shell.learn_health` looks up the graphics card and the sound's output, waiting for neither |
| `providers` | `view_keys` and `view_jobs` in the settings, under Advanced (Ctrl+Shift+K); `view_chip` in the top bar |
| `generate` | over the window (Ctrl+Shift+G, Ctrl+Shift+V) |

## Checking

From the repository root:

```sh
tools/blood check apps/zonda_ui
tools/build-bin zondad.main -o out/zondad && tools/build-bin mock_acp.main -o out/zonda-mock-acp && tools/build-bin mock_media_tool.main -o out/zonda-mock-media-tool
ZONDA_DAEMON_BIN=$PWD/out/zondad ZONDA_MOCK_ACP_BIN=$PWD/out/zonda-mock-acp ZONDA_MOCK_MEDIA_TOOL_BIN=$PWD/out/zonda-mock-media-tool tools/blood test apps/zonda_ui
```

The three media-tool live tests fail hard without `zondad` and `zonda-mock-media-tool` (via absolute paths in `ZONDA_DAEMON_BIN` and `ZONDA_MOCK_MEDIA_TOOL_BIN`); older daemon live tests still print "skipped" and pass without `zondad`. In a `probe.Stage`, `zonda_ui.TO_SPANISH` switches the language from the command bar.

To see the window without a screen, in both looks and at both sizes, with folders of your own so that nothing touches the real ones:

```sh
tools/blood build zonda_ui.main -o out/zonda_ui
out/zonda_ui --size 1440x900 --snap out/a.png --tree out/a.json --at 1.2 -- \
  --runtime-dir "$dir/run" --config-dir "$dir/config" --projects-dir "$dir/projects" --project "$dir/projects/NAME" --look light --locale es
```

`warnings` in the tree must be empty: each one is text that is cut or a box that sticks out. Look at 1440x900 and 860x560. Stop the daemon of `$dir/run` afterwards, by the `pid` in its `daemon.json`.

To drive the real window on a private screen (input, sound, portals, or two apps side by side), use `tools/desk`:

```sh
tools/desk run apps/zonda_ui/flows/scrub_play.desk --app out/zonda_ui --project "$dir/projects/NAME" --out out/desk-run
```

`switch_slides.desk` opens the slides of the carousel in `flows/switch-slides-project` and checks that each is on the canvas with the press.

Flows that reference extra template variables (such as `${ZONDAD}` or `${LOCALE}` in `copy_docs.desk` and `dev-mode.desk`) take them via `--var KEY=VALUE`. See `AGENTS.md` for `tools/desk compare` and interactive desk commands.
