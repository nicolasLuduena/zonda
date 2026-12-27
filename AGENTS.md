# Zonda

Zonda is a local-first, non-destructive creative studio and media composition workspace built in Blood (`0.0.23`), featuring a strict layered architecture (`pkg/time` exact rational/integer ticks, `pkg/doc` core, `pkg/proto`, `pkg/engine`, `apps/render` GPU rendering, `apps/zondad` local daemon, `apps/zonda_cli` CLI, and `apps/zonda_ui` desktop UI with Fluent BCP-47 i18n and agent-native Plugins, Skills, and ACP integration).

Layer order (`docs/adr/0001-crate-dag-and-boundaries.md`), lowest first: `time` → `doc` → `proto` → `engine`, `render`, `media`, `plugin` → `acp` → `daemon` → `UI`. The UI reaches the engine only through the daemon.

Agent workflow and verification conventions live under `docs/agents/`:

- `docs/agents/issue-tracker.md` — GitHub Issues conventions and wayfinding operations
- `docs/agents/triage-labels.md` — Canonical triage label vocabulary
- `docs/agents/domain.md` — Glossary and ADR layout and consumer rules
- `docs/agents/verification.md` — Threat-model invariants and verification suites

## Where to work

There are three nested Blood workspaces. Blood loads the whole workspace even when you name one package, so run from the smallest folder that holds your change.

| Folder | Holds | Run from there |
|---|---|---|
| `pkg/` | Pure packages and vendored pure libs in `pkg/vendor/`. No C, no `ui` | `../tools/blood test`, `check`, `lint <pkg..>` (name our packages to skip vendored advice) |
| `.` | Everything: `apps/` (window programs, daemon, CLI) and packages that call C | `tools/build-bin APP.main -o out/APP` (shared cache + lock-recheck), `tools/heavy tools/blood test apps/APP` (path form avoids symbol clashes like `probe`; bare `test` runs 1,300 `ui` tests) |
| `vendor/blood/` | Upstream's `ui` with our Linux host patch | `../../tools/blood test pkg/ui` |

`tools/blood` is the pinned `0.0.23` toolchain and fetches what it lacks (toolchain, `wgpu-native`, HarfBuzz) into `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}`. Read `tools/blood guide`, `guide std`, `guide ffi` before writing Blood; the language is newer than your training.

The tests in `pkg/acp/acceptance_client_tests.blood` that start the mock agent (`apps/mock_acp`) fail with `MockBinaryNotFound` until you build it: `tools/build-bin mock_acp.main -o out/zonda-mock-acp`, from `.`. They look in `out/`; `ZONDA_MOCK_ACP_BIN` names another one, by its absolute path. The daemon never looks in its working folder, only beside itself and on `PATH`.

Commit new files before timing a build: uncommitted ones make checks several times slower.

Each workspace has its build store outside the checkout, at `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}/stores/<path of the workspace>/.blood`. Two builds in one workspace at the same time end the first with `superseded by a newer owner`.

The first build in a new checkout takes over the build store of the checkout with the nearest commit, in about a second (`tools/warm-store`), where the file system can share blocks. It leaves a store that is in use, changed in the last seconds, or that others can write to; with none left, the build starts from nothing. It also deletes the stores of checkouts that are gone. To start from nothing yourself, set `BLOOD_DB` to a new folder outside the checkout.

## Sharing the machine

- **Heavy commands run under `tools/heavy`**: prefix `blood build`, `blood test`, `blood check`, `blood lint`, and `ci-test` with `tools/heavy` (from `.`; `../tools/heavy` from `pkg/`). It bounds concurrent Blood builds/tests to `ZONDA_HEAVY_BLOOD_SLOTS` (default `2`) and checks/lints to a separate `ZONDA_HEAVY_CHECK_SLOTS` pool (default `2`), serializes `pkg/ui` (1,300+ tests) to 1 slot, runs `ci-test` and all other commands one at a time under a third lock (`ci-test` has timing tests), and caps default `BLOOD_JOBS` per Blood slot (unless you set `BLOOD_JOBS` explicitly) using fixed lock paths under `/run/user/<uid>/zonda-heavy-*.lock` (falling back to `/tmp/zonda-heavy-<uid>-*.lock`) regardless of `ZONDA_BLOOD_CACHE` or `XDG_RUNTIME_DIR`.
- **Reuse compiled binaries across worktrees with `tools/build-bin`**: use `tools/build-bin ENTRY -o out/BIN` (e.g. `tools/build-bin zondad.main -o out/zondad`, `tools/build-bin mock_acp.main -o out/zonda-mock-acp`, `tools/build-bin mock_media_tool.main -o out/zonda-mock-media-tool`, `tools/build-bin zonda_ui.main -o out/zonda_ui`) instead of raw `tools/blood build`. Clean scoped inputs hit `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}/bin/` via double-checked locking + atomic publish, so reviewers and sibling worktrees skip duplicate compiles (and UI-only edits still hit cache for `mock_acp.main`, `mock_media_tool.main`, and `zondad.main`). Dirty scoped trees bypass the shared cache safely.
- **Skip `blood test pkg/ui` unless `vendor/blood/` changed**: it runs 1,300+ tests and peaks near 5 GB RAM.
- Keep the workspace small. Loading all of upstream Blood peaks at 18 GB; our workspace needs under 4 GB.
- Save the PID of every process you start and stop it by that PID. Private test servers share names with the user's real ones, and `pgrep -f` matches your own shell.
- Windows and sound under test go to a private screen and speaker (`XDG_RUNTIME_DIR=/tmp/zv`), away from the user's session.

## Private desktop (`tools/desk`)

Run GUI, input, sound, sync and portal tests in an isolated headless Sway desk (private D-Bus, PipeWire speaker+mic, virtual keyboard/pointer, real `xdg-desktop-portal-gtk`):

- **Scripted test:** `tools/desk run TEST.desk --app BIN --project DIR --out OUT` (writes `summary.json`, shots, and `failure.png` on any failed step; tears down on crash).
- **Two apps side by side:** `tools/desk compare TEST.desk --project DIR --app-a a=CMD --app-b b=CMD --out OUT` (copies project for each, writes `side-by-side/*.png`).
- **Interactive desk:** `id=$(tools/desk start --size 1280x800 --hz 120 --scale 1 --layout us)` then `exec`, `input`, `shot`, `record`, `sync`, `dialog`, `diff`, `stop "$id"`.
- **Script verbs:** `screen`, `layout`, `start`, `wait (window|change|still|text|file|sound|exit)`, `press`, `keys`, `hold`, `type`, `move`, `click`, `drag`, `scroll`, `shot`, `record-start`/`-stop`, `sync-start`/`-stop`, `dialog-choose`, `expect (shot|diff|text|file|sound|sync|exit)`.
- Coordinates `x,y` or `50%,80%` are window-relative (`screen:x,y` for full output). Multiple desks run safely in parallel; pass `--no-portal` when a test needs no file dialog.

## Read when

- Changing the window host, `ui`, or the pinned Blood commit: `vendor/README.md`, `docs/blood/adr/0001-pinned-blood-and-host-patch.md`
- Adding a package, or wondering where one goes: `docs/blood/adr/0002-repo-layout.md`
- Drawing with the GPU, or showing a texture in a window: `docs/blood/adr/0003-gpu-route.md`, `apps/gpu_route`
- Naming widgets for UI scripts and `probe`: `docs/blood/adr/0006-widget-naming-and-probe.md`
- Canvas text shaping and bundled fonts: `docs/blood/adr/0008-canvas-text-engine.md`
- Packaging or releasing: `docs/blood/adr/0009-linux-bundles.md`, `.changesets/README.md`

## Traps

Language:

| Trap | Instead |
|---|---|
| `for x in [24, 30]` is refused as untyped | Suffix the first element: `24i64` |
| `x?` on an `Option` returns from the function | `let .Some(v) = x else { .. }` |
| There is no `i128` | `std.u64.mul_wide` and `div_rem_wide` |
| `"\$"` is not an escape | `"$$"` |
| `find` and `find_from` fail when nothing is found | Wrap them in `try` |
| Fixed arrays have no `.contains` | A `match` or a `Vec` |
| A closure that captures can't be stored in a variable or field | A named function, or `let f: fn(u64) -> u64 = { x => x + 1 }` without captures |
| `if x is .Some(v)` binds a copy that can't be changed in place | `.Some(held) { let v = held; .. }`, and put it back where it belongs |
| A dot-call on a type of a package that isn't in `deps` is refused | Add the package; in `apps/zonda_ui` never the engine |
| JSON decoding ignores unknown fields by default | `@std.Json(deny_unknown_fields)` |
| `catch` guards can't call functions with `needs` | Test inside the arm |
| A match arm returning `text[..n]` makes the whole result a borrow | `"${text[..n]}"` |

C and shaders:

| Trap | Instead |
|---|---|
| A C struct parameter `x: S` is passed as `const S*` | `move x: S` passes by value |
| Blood can't embed a file | `tools/embed-wgsl` / `tools/embed-text` writes a string + test catching stale copies |
| Off-screen mode hides window-only bugs | Take a private-screen screenshot too |
| `avformat_open_input` follows a playlist renamed to `.mp4` to other files | `media_open` from `apps/media_open/media_open.h`; a test refuses the other |

Packages:

| Trap | Instead |
|---|---|
| A workspace member without a manifest breaks every command | Create `package.blood` first |
| `members` refuses `*`, `../x` and symlinks | `"./*"` works |
| `batches` paths start at the workspace root | Leave them out of vendored manifests |
| `blood test` drops `LD_LIBRARY_PATH` for most test programs | Link C libraries statically or from system paths |

## Agent skills

### Issue tracker

GitHub Issues on `nicolasLuduena/zonda` via the `gh` CLI (PRs as a request surface: off). See `docs/agents/issue-tracker.md`.

### Triage labels

Canonical five-label triage vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` and `docs/adr/` at the repo root). See `docs/agents/domain.md`.

### Verification

Zonda threat-model guardrails and verification suites. See `docs/agents/verification.md` (and gitignored `.agents/verification.local.md` for local models and remote targets).
