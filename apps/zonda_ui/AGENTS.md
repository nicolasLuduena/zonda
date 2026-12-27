# `apps/zonda_ui`

Read `apps/zonda_ui/README.md` before changing a panel or frame flow (it owns the `Shell`/`Desk`/`Ask`/`Event`/`Out` contract, `Choice` preview-on-hover/keep-on-click rules, command bar, AI request fate table, and panel map) and `docs/design/ui-style.md` for visual and copy conventions.

## First-check commands

Run from the repository root:

```sh
tools/heavy tools/blood check apps/zonda_ui
tools/build-bin zondad.main -o out/zondad && tools/build-bin mock_acp.main -o out/zonda-mock-acp && tools/build-bin mock_media_tool.main -o out/zonda-mock-media-tool
tools/heavy tools/ci-test apps/zonda_ui
```

Tight inner loop on one test file:

```sh
ZONDA_DAEMON_BIN=$PWD/out/zondad ZONDA_MOCK_ACP_BIN=$PWD/out/zonda-mock-acp ZONDA_MOCK_MEDIA_TOOL_BIN=$PWD/out/zonda-mock-media-tool \
  tools/heavy tools/blood test -k 'name' apps/zonda_ui/choices_tests.blood
```

## Invariants

- **Strict UI-to-engine firewall**: `apps/zonda_ui/package.blood` must never depend on `zonda.engine`. All project mutations flow through `zondad` via `bridge.blood` (`Out.ask(.Edit { .. })` / `Out.call_project`).
- **Generic BCP-47 i18n**: route all user-facing strings through `desk.say("key")` / `desk.say_with(...)` backed by Fluent `.ftl` catalogs in `pkg/i18n/locales/` (regenerate bundled strings with `pkg/i18n/gen_bundled.py`). Never hardcode UI display text or two-language enums.
- **Widget `probe.name` stability**: name interactive widgets with `probe.name` (`apps/probe/name.blood`, `docs/blood/adr/0006-widget-naming-and-probe.md`) and preserve existing names across layout/visual changes so flows and tests keep resolving them.
- **One transaction builder per choice**: build hover previews and committed edits from the same `Choice` (`apps/zonda_ui/choice.blood`) against `desk.mirror`; only canvas drawing reads `desk.shown()`. Let `Shell.keep_preview` own preview teardown.
- **No per-frame scans or blocking**: `view` runs every frame—precompute project-wide state in `facts.blood`, virtualize long lists (`rows_in_sight`), and run network/disk work off the UI thread.

## Headless inspection & private desktop verification

- **Headless unit & layout checks**: drive scenes via `probe.Stage` (`apps/probe/stage.blood`) and `ui.FakeShell` (`vendor/blood/pkg/ui/inspect/tape.blood`), and inspect layout/overflow invariants with `vendor/blood/pkg/ui/inspect/audit.blood` (`audit_frame_panes`) and `vendor/blood/pkg/ui/inspect/layout_lint.blood` (`LayoutLintConfig`).
- **Off-screen snapshots**: build `tools/build-bin zonda_ui.main -o out/zonda_ui` and capture `--snap` + `--tree` at `1440x900` and `860x560` in light and dark looks using isolated `--runtime-dir`/`--config-dir`/`--projects-dir`; `warnings` in the tree JSON must be empty. Stop the temporary daemon by its PID in `daemon.json`.
- **Real-window verification (`tools/desk`)**: verify input, sound, portals, or window-only rendering on a private headless Sway desk (e.g., `tools/desk run apps/zonda_ui/flows/scrub_play.desk --app out/zonda_ui --project DIR --out OUT`).
