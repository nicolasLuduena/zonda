# Workbench redesign: shared spec

The maintainer approved this overhaul. It replaces `docs/design/ui-style.md`: ignore that file, square corners included. Integration branch: `redesign/workbench`.

**The picture to match is the prototype**, `docs/design/command-bar-prototype/` (`shots/*.jpg`, `style.css` for exact tokens, `app.js` for behavior). It is throwaway HTML: copy its look and behavior, not its code. Agent replies in it are fake.

**Goal:** someone who has never seen Zonda opens it, picks what to make, connects their agent with one button, and gets a result. Plain words, nothing important hidden, nothing lost from today's abilities.

## The window

Always: outputs and layers left, canvas centre, conversation right. That is today's `EditorFirst` pane order. The Chat-First/Editor-First and EN/ES switches leave the top bar (language stays a command; `--layout` stays accepted).

- **Look:** `.work` tokens in `style.css`, light and dark. Rounded floating panels with gaps on a tinted stage, pill command bar, blue for selection and the main action. Icons only where they are standard (play, close, chevron), each with a label and tooltip; words elsewhere.
- **Top bar:** project name (switcher), Undo, Redo; the command bar in the centre; Versions, Export.
- **Command bar:** the palette, always visible, no scrim. `Ctrl+K`, `Ctrl+Shift+P` and `/` focus it. Results open below it, grouped, and end with "ask your agent" for the typed text. With a layer or clip selected it shows its name as a token and lists its commands first. Scopes such as Versions, Projects and Messages are the same menu, filtered. At its right end: the agent in use and its state.
- **Left:** tabs Project and Media. Project: Outputs (thumbnail, name, kind), then Layers. Media: everything imported, as pictures; pointing at one shows it on the page, pressing or dragging adds it; import, relink and copy into project live here. Collapsible with `Ctrl+B`, and by itself when the window is narrow (#236).
- **Right:** tabs Chat, Edit, Caption, and Transcript for video only. Selecting a layer or clip shows Edit; letting go returns to the tab before. With nothing selected, Edit holds the output's sizes (the platform presets). There is no Brand section: brand kits are dropped (#214).
- **Skills:** a button in the message box opens them above it. Pressing a skill puts it in the message; each has a switch, for this project or for all. The command bar lists them too.
- **Below the canvas:** pages, or transport and timeline.
- **Words:** Output for Deliverable, Carousel/Poster/Reel for Static/Timed, Versions for History, Edit for Inspector, Caption for Copy Doc, Media for Smart Media. Only the shown text changes; code, keys and `GLOSSARY.md` terms stay.

## Pointing previews, pressing keeps

Pointing at a command, version, color, size, or a turn's Before/After shows the result on the canvas without changing the project. Leaving restores it. An agent request is never previewed: nobody knows the result before it runs. The open menu must not cover the picture; the canvas fits below it.

Contract (built in P1):

- Daemon: `POST /v1/projects/preview` with `project_dir`, `revision`, and one of `transaction` or `snapshot_id`. It answers with the resulting project JSON. It never writes, never changes the revision or undo history, and sends no event.
- UI: `Ask.Preview { label, change }` and `Ask.EndPreview`. The shell keeps `desk.preview: Option<Preview { label, mirror }>`; pictures read `desk.shown()` (preview, else mirror). Everything that edits reads `desk.mirror`. A late answer for a preview that has ended is dropped. A real edit, project change or disconnect ends the preview.

## Agents

One button takes an agent from any state to ready: Connect installs it and goes on to sign-in. No terminal unless the agent leaves no other way. Zonda picks an agent that is ready by itself. A request sent before one is ready is kept and sent when it is.

Contract (built in A1):

- `ChatAgentState` gains `signed_out`. `ChatAgentStatusResponse` gains `auth_methods: [{ id, name, description }]`.
- `POST /v1/chats/agent-sign-in` with `profile`, optional `method_id`, optional `project_dir`, answers `ChatAgentStatusResponse`.
- `project_dir` becomes optional for agent status and install too: first run has no project.

## Rules for every task

- Read `AGENTS.md`, this file, `apps/zonda_ui/README.md`, and `tools/blood guide` topics you need.
- Work only in your own worktree and files listed as yours. Outside them, make the smallest change that works and list it in your report.
- Every visible text goes through Fluent, `en` and `es`, then `pkg/i18n/gen_bundled.py`. Keep new keys together under one comment for your task, so merges stay simple.
- Keep widget keys (`probe.name`) that still make sense. Every control has a label, works from the keyboard and shows focus. Text contrast is at least 4.5:1.
- No blocking in the UI thread, and drawing stays under 8.33 ms.
- Tests: change an expectation only where this spec changes what it checks, and never delete or loosen a check of behavior, data safety or security. Changes under `tests/fixtures` or `tests/snapshots` go in their own commit, `test(redesign): amend frozen tests`, listed in your report.
- Add tests for new behavior. Run with `ZONDA_DAEMON_BIN=$PWD/out/zondad` (build it first). The UI suite takes about 45 s and passed 493 of 493 at the start. While working, run single packages or `-k`; run independent checks side by side in one call, but at most one full suite or release build at a time (`tools/heavy`).
- Look at your work: `scripts/ui-snap.sh`, or `out/zonda_ui --snap` with `--size` 1440x900 and 860x560, in `en` and `es`. Open the pictures and compare them with the prototype. Never use the user's real desktop, daemon, `~/ZondaProjects` or config; pass your own `--runtime-dir`, `--config-dir`, `--projects-dir`. Demo project: `scripts/demo-project.sh --no-build` with the same three options.
- Big scratch goes to `/home/batman/orca/scratch/zonda/<task>/`; delete it at the end. Stop processes you started by PID.
- Commit in small steps on your branch, no attribution lines. Never push, open a PR, or touch other branches.
- Report briefly: branch and SHA, what works, test counts, files touched outside yours, pictures' paths, and anything unfinished or uncertain. Do not claim what you did not run.
