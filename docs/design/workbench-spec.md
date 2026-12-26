# Workbench redesign: shared spec

The maintainer approved this overhaul. It replaces `docs/design/ui-style.md`: ignore that file, square corners included. Integration branch: `redesign/workbench`.

**The picture to match is the prototype**, `docs/design/command-bar-prototype/` (`shots/*.jpg`, `style.css` for exact tokens, `app.js` for behavior). It is throwaway HTML: copy its look and behavior, not its code. Agent replies in it are fake.

**Goal:** someone who has never seen Zonda opens it, picks what to make, connects their agent with one button, and gets a result. Plain words, nothing important hidden, nothing lost from today's abilities.

## The window

Always: outputs and layers left, canvas centre, conversation right. That is today's `EditorFirst` pane order. The Chat-First/Editor-First and EN/ES switches leave the top bar (language stays a command; `--layout` stays accepted).

- **Look:** `.work` tokens in `style.css`, light and dark. Rounded floating panels with gaps on a tinted stage, pill command bar, blue for selection and the main action. Icons only where they are standard (play, close, chevron), each with a label and tooltip; words elsewhere.
- **Top bar:** project name (switcher), Undo, Redo; the command bar in the centre; Versions, Export.
- **Command bar:** the palette, always visible, no scrim. `Ctrl+K`, `Ctrl+Shift+P` and `/` focus it from anywhere, text fields included. Results open below it, grouped, and end with "ask your agent" for the typed text. With a layer or clip selected it shows its name as a token and lists its commands first. Scopes such as Versions, Projects and Messages are the same menu, filtered.
- **Left:** tabs Project, Media and Brand. Project: Outputs (thumbnail, name, kind), then Layers. Media: everything imported, as pictures; pressing or dragging one adds it, and a dragged one is seen on the page at once; import, relink and copy into project live here. Collapsible with `Ctrl+B`, and by itself when the window is narrow (#236).
- **Right:** tabs Chat, Edit, Caption, and Transcript for video only. Selecting a layer or clip shows Edit; letting go returns to the tab before. With nothing selected, Edit holds the output's sizes (the platform presets). In Edit, colors and fonts come from the brand kit in use.
- **Brand:** the kits as rows of swatches, then the colors, fonts, logo and voice of the one in use. Pointing at a kit shows the whole project in it, pressing applies it as one undoable step. With a layer selected, a color or font is used on it; Edit changes it everywhere it is used. The logo is added like media. New copies the kit in use, or starts a request to the AI. Colors, fonts, logo and voice are ordinary project variables, so they work now; the list of kits and New come with #214.
- **Message box:** at its bottom, the AI in use (press to switch or connect another), Skills, Send.
- **Conversation names (#188):** a conversation names itself: the first words of its first request, then the title the AI sends. Pointing at a name, in the header or the list, shows Rename; it is edited right there. `F2` on a row and "Rename this conversation" in the command bar do the same. Enter or clicking away keeps it, Escape doesn't, and clearing it returns to the automatic name. A name the user typed is never replaced. Names are not part of undo. No raw `chat-…` id is ever shown.
- **Skills:** a button in the message box opens them above it. Pressing a skill puts it in the message, where it takes the button's place until removed; each has a switch, for this project or for all. The command bar lists them too.
- **Below the canvas:** pages, or transport and timeline.
- **Words:** Output for Deliverable, Carousel/Poster/Reel for Static/Timed, Versions for History, Edit for Inspector, Caption for Copy Doc, Media for Smart Media, "AI" or its own name for the agent. Only the shown text changes; code, keys and `GLOSSARY.md` terms stay.

## Pointing previews, pressing keeps

Pointing at a command, version, color, size, or a turn's Before/After shows the result on the canvas without changing the project. Leaving restores it. An agent request is never previewed: nobody knows the result before it runs. The open menu must not cover the picture; the canvas fits below it.

Contract (built in P1):

- Daemon: `POST /v1/projects/preview` with `project_dir`, `revision`, and one of `transaction` or `snapshot_id`. It answers with the resulting project JSON. It never writes, never changes the revision or undo history, and sends no event.
- UI: `Ask.Preview { label, change }` and `Ask.EndPreview`. The shell keeps `desk.preview: Option<Preview { label, mirror }>`; pictures read `desk.shown()` (preview, else mirror). Everything that edits reads `desk.mirror`. A late answer for a preview that has ended is dropped. A real edit, project change or disconnect ends the preview.

## Connecting an AI

The person picks which AI they use. Everything after that follows by itself, in one place; the only thing left to them is signing in.

- **Names people know:** Claude (runs Claude Code), ChatGPT (Codex), Gemini (Gemini CLI), OpenCode. Under each, the account it uses. No "not installed", no agent list with states, no status dot in the top bar, no popover.
- **One block, `Connect`,** full size on first run, compact in the chat between the conversation and the message box. It is never a dialog and never blocks the editor.
- **Picking:** "Which AI do you use?", four large buttons, those found on this computer first and marked so.
- **Connecting:** the same block becomes three lines: get it ready, sign in, connected. A line that isn't needed isn't shown. Each starts the next, and the browser opens by itself. "Open the page again" and Cancel are the only buttons.
- **Done:** the block goes away. First run continues to "What are you making?"; in the chat, waiting messages are sent in order and the message box gets the focus.
- **No browser sign-in:** no agent takes a pasted code or key through Zonda, so there is never a field for one. For `terminal`, the sign-in line shows the command with Copy, says where to run it, and carries on by itself once a check says it worked. For `api_key`, it says to set the key up in the agent. A browser method always goes first; the others sit behind "Another way to sign in".
- **OpenCode** works without an account, on free models, so it has no sign-in line. It is always `ready`, so being found is no sign that the person wants it: it never skips the picker unless it was the last AI used.
- **It fails:** one plain sentence on the line that failed, "Try again" and "Choose another". The raw output sits behind "Details".
- **Already signed in on this computer:** skip all of it, starting with the last AI used, then Claude, ChatGPT, Gemini. Checking all four takes 1 to 3.5 seconds, 10 without a network: show "What are you making?" at once, never a flash of the picker, and hold a request made meanwhile. First run opens on "What are you making?" with "Using Claude" and Change.
- **Asking first is fine:** the request appears in the conversation as sent, says it waits, can be removed, and runs once connected. Typed text is never lost.
- **Signed out later:** the block says "Claude signed out" with Sign in and "Use another AI". The conversation stays.
- **Switching:** the button in the message box. The AI in use keeps working until the new one is connected.
- Skip is always there; everything except asking works without an AI.

Contract (built in A1):

- `ChatAgentState` gains `signed_out`. `ChatAgentStatusResponse` gains `auth_methods: [{ id, name, description, kind, terminal? }]`, where `kind` is `browser`, `terminal` or `api_key`. Details per agent: `docs/agents-connection.md`.
- `POST /v1/chats/agent-sign-in` with `profile`, optional `method_id`, optional `project_dir`, answers `ChatAgentStatusResponse` once sign-in is over, at most five minutes later. Asking again replaces the running one (409 for the old), hanging up cancels it.
- `project_dir` becomes optional for agent status and install too: first run has no project.

## Second round

The frame, previews, conversation names and sign-in are built. What is inside the panels still looks and reads as before. Five tasks, each with its own files under `apps/zonda_ui/`; `shell`, `frame`, `desk`, `bridge` and `apps/kit` are shared: smallest change, listed in the report.

Decisions of the first round that hold for all: only a person picks a clip or layer; Escape is bound once, in `Shell.escape`; a press on anything laid out from a preview only ends the preview; what edits reads `desk.mirror`; actions that can't work are disabled, or left out of the command bar; disabled text has at least 3:1; errors use `zonda_ui.banner`; text a person may want to copy uses `kit.selectable_text`.

- **R1 Chat** (`panels/chat`, not agent states; `panels/skills`): shots `conversations`, `workbench`, `skills`. One header with the conversation's name and the list of past ones, newest first, instead of the Agent and Skills tables and the row of threads. Names and Rename as above (`chat_title_updated`, `/v1/chats/rename`, `thread.summary()`; never the raw id). Requests as rows with Before/After of what they changed. A sent message appears at once and goes back to the box when it fails (#220). Steps in one row that opens (#225). Message box: AI in use, Skills, Attach, permission mode, Send. Skills reachable with no project open.
- **R2 Connecting an AI and first run** (new `panels/connect`; agent states and checks of `panels/chat`; `bridge` for Cancel): shots `first-run`, `first-run-connect`, `connect-*`. All of "Connecting an AI" above. "What are you making?" starts a carousel, poster or reel, or opens a project. Tested with fake agents only.
- **R3 Project and Media** (`panels/projects`, `layers`, `media`, `generate`): shots `workbench`, `media`. Outputs with picture, name and kind, one New; Rename, Hide, Lock and order show on pointing or focus, and always when set. Media as pictures.
- **R4 Edit, Brand and Versions** (`panels/inspector`, `presets`, `copy_docs`, `time_travel`, `compare`, `palette` rows): shots `brand`, `workbench`. Every place that offers a value previews it on pointing: colors, fonts, sizes, versions, commands of the bar. Brand shows the project's colors, fonts, logo and voice; leave room for kits (#214), show no dead button.
- **R5 Player and timeline** (`panels/player`, `timeline`, `transcript`, `mask`, `export`): one clear play button under the canvas, time, step, mute, loop, `Space` (#223); clip actions near the clip; no debug words such as `YUV420P`. Also: the window remembers light or dark.

## Rules for every task

- Read `AGENTS.md`, this file, `apps/zonda_ui/README.md`, and `tools/blood guide` topics you need.
- Work only in your own worktree and files listed as yours. Outside them, make the smallest change that works and list it in your report.
- Every visible text goes through Fluent, `en` and `es`, then `pkg/i18n/gen_bundled.py`. Keep new keys together under one comment for your task, so merges stay simple.
- Keep widget keys (`probe.name`) that still make sense. Every control has a label, works from the keyboard and shows focus. Text contrast is at least 4.5:1.
- No blocking in the UI thread, and drawing stays under 8.33 ms.
- Tests: change an expectation only where this spec changes what it checks, and never delete or loosen a check of behavior, data safety or security. Changes under `tests/fixtures` or `tests/snapshots` go in their own commit, `test(redesign): amend frozen tests`, listed in your report.
- Add tests for new behavior. Run with `ZONDA_DAEMON_BIN=$PWD/out/zondad` (build it first). The UI suite takes about 45 s. While working, run single packages or `-k`; run independent checks side by side in one call, but at most one full suite or release build at a time (`tools/heavy`).
- Look at your work: `scripts/ui-snap.sh`, or `out/zonda_ui --snap` with `--size` 1440x900 and 860x560, in `en` and `es`. Open the pictures and compare them with the prototype. Never use the user's real desktop, daemon, `~/ZondaProjects` or config; pass your own `--runtime-dir`, `--config-dir`, `--projects-dir`. Demo project: `scripts/demo-project.sh --no-build` with the same three options.
- Big scratch goes to `/home/batman/orca/scratch/zonda/<task>/`; delete it at the end. Stop processes you started by PID.
- Commit in small steps on your branch, no attribution lines. Never push, open a PR, or touch other branches.
- Report briefly: branch and SHA, what works, test counts, files touched outside yours, pictures' paths, and anything unfinished or uncertain. Do not claim what you did not run.
