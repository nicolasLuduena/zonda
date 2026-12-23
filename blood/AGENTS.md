# Zonda in Blood

A rebuild of the Rust Zonda in Blood. The Rust code in `crates/` is frozen at `3b04b1d` and is the **oracle**: where the port and the oracle differ, the port is wrong. Leave `crates/` and `tests/` as they are; if a frozen test looks wrong, report it.

Layer order (`docs/adr/0001` at the repo root), lowest first: time → doc → proto → engine, render, media, plugin → acp → daemon → UI. The UI reaches the engine only through the daemon.

## Where to work

There are three nested workspaces. Blood loads the whole workspace even when you name one package, so run from the smallest that holds your change.

| Folder | Holds | Run from there |
|---|---|---|
| `pkg/` | Pure packages, plus the harness programs (`compare`, `subject`) and vendored pure libs in `pkg/vendor/`. No C, no `ui` | `../tools/blood test`, `check`, `lint <pkg..>` (name our packages to skip vendored advice) |
| `.` | Everything: `apps/` (window programs) and packages that call C | `tools/blood build APP.main -o out/APP`, `tools/blood test apps/APP` (path form avoids symbol clashes like `probe`; bare `test` runs 1,300 `ui` tests) |
| `vendor/blood/` | Upstream's `ui` with our Linux host patch | `../../tools/blood test pkg/ui` |

`tools/blood` is the pinned 0.0.19 toolchain and fetches what it lacks. Read `tools/blood guide`, `guide std`, `guide ffi` before writing Blood; the language is newer than your training.

## A port is done when

1. The frozen `acceptance_*` tests for it are translated and pass (`blood test`, then `check` and `lint` once).
2. Its operations are `ported: true` in the harness and `blood/harness/run` reports 0 failures, with every error kind the Rust code can return showing up in the summary. `harness/README.md` says how to add an operation.
3. You reported what the Rust version does that no test covers.

Commit new files before timing a build: uncommitted ones make checks several times slower.

## Sharing the machine

- **Heavy commands run one at a time**: any cargo build, the harness's first run in a worktree, and whole-package test runs over about 1,000 tests (10 GB each, whatever `BLOOD_JOBS` says). Prefix them with `tools/heavy` (from `blood/`; `../tools/heavy` from `blood/pkg/`), which locks a single fixed path (`/run/user/<uid>/zonda-heavy.lock`, falling back to `/tmp/zonda-heavy-<uid>.lock`) regardless of `ZONDA_BLOOD_CACHE` or `XDG_RUNTIME_DIR`.
- Keep the workspace small. Loading all of upstream Blood peaks at 18 GB; our workspace needs under 4 GB.
- Two harness runs at once need different `ZONDA_HARNESS_SCRATCH` folders.
- Save the PID of every process you start and stop it by that PID. The private test servers share names with the user's real ones, and `pgrep -f` matches your own shell.
- Windows and sound under test go to a private screen and speaker (`XDG_RUNTIME_DIR=/tmp/zv`), away from the user's session.

## Private desktop (`tools/desk`)

Run GUI, input, sound, sync and portal tests in an isolated headless Sway desk (private D-Bus, PipeWire speaker+mic, virtual keyboard/pointer, real `xdg-desktop-portal-gtk`):

- **Scripted test:** `tools/desk run TEST.desk --app BIN --project DIR --out OUT` (writes `summary.json`, shots, and `failure.png` on any failed step; tears down on crash).
- **Two apps side by side:** `tools/desk compare TEST.desk --project DIR --app-a rust=CMD --app-b blood=CMD --out OUT` (copies project for each, writes `side-by-side/*.png`).
- **Interactive desk:** `id=$(tools/desk start --size 1280x800 --hz 120 --scale 1 --layout us)` then `exec`, `input`, `shot`, `record`, `sync`, `dialog`, `diff`, `stop "$id"`.
- **Script verbs:** `screen`, `layout`, `start`, `wait (window|change|still|text|file|sound|exit)`, `press`, `keys`, `hold`, `type`, `move`, `click`, `drag`, `scroll`, `shot`, `record-start`/`-stop`, `sync-start`/`-stop`, `dialog-choose`, `expect (shot|diff|text|file|sound|sync|exit)`.
- Coordinates `x,y` or `50%,80%` are window-relative (`screen:x,y` for full output). Multiple desks run safely in parallel; pass `--no-portal` when a test needs no file dialog.

## Read when

- Changing the window host, `ui`, or the pinned Blood commit: `vendor/README.md`, `docs/adr/0001`
- Adding a package, or wondering where one goes: `docs/adr/0002`
- Drawing with the GPU, or showing a texture in a window: `docs/adr/0003`, `apps/gpu_route`
- Changing what the harness compares or ignores: `docs/adr/0004`
- Naming widgets for UI scripts and `tools/compare-ui`: `docs/adr/0006`

(These ADRs are in `blood/docs/adr/`.)

## Traps

Language:

| Trap | Instead |
|---|---|
| `for x in [24, 30]` is refused as untyped | Suffix the first element: `24i64` |
| `match try f() {` reads `{` as a closure | Bind the result first |
| `x?` on an `Option` returns from the function | `let .Some(v) = x else { .. }` |
| There is no `i128` | `std.u64.mul_wide` and `div_rem_wide` |
| `"\$"` is not an escape | `"$$"` |
| `find` and `find_from` fail when nothing is found | Wrap them in `try` |
| Fixed arrays have no `.contains` | A `match` or a `Vec` |
| Closures can't be stored in a variable or field | A named function |
| JSON decoding ignores unknown fields; Rust's `deny_unknown_fields` types don't | `@std.Json(deny_unknown_fields)` |
| `catch` guards can't call functions with `needs` | Test inside the arm |
| A scope with more than eight `fork`s in its text passes `check` and fails `build` with `UseUninit` | One `fork` in a loop, with an `if` inside |
| A match arm returning `text[..n]` makes the whole result a borrow | `"${text[..n]}"` |

C and shaders:

| Trap | Instead |
|---|---|
| A C struct parameter `x: S` is passed as `const S*` | `move x: S` passes by value |
| Blood can't embed a file | `tools/embed-wgsl` writes a string, and a test that catches a stale copy |
| Off-screen mode hides window-only bugs | Take a private-screen screenshot too |

Packages:

| Trap | Instead |
|---|---|
| A workspace member without a manifest breaks every command | Create `package.blood` first |
| `members` refuses `*`, `../x` and symlinks | `"./*"` works |
| `batches` paths start at the workspace root | Leave them out of vendored manifests |
| `blood test` drops `LD_LIBRARY_PATH` for most test programs | Link C libraries statically or from system paths |
