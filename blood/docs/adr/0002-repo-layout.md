# Blood ADR-0002: Vendored `ui`, and a second workspace for the pure packages

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Apps need `pkg/ui` with our host patch. A fresh worktree must build with one command, nothing may need a new remote, and the pure packages (`zonda.time`, later doc, proto and engine) must check and test without loading `ui`. Blood parses every package of a workspace even when asked for one: with `ui` present, a cold `test` of `zonda.time` took 16.8 s instead of 1.4 s, and a syntax error in `ui` failed it.

## Decision

| Path under `blood/` | What |
|---|---|
| `pkg/*` | Our pure packages and the comparison harness's two programs. `pkg/workspace.blood` makes this folder a workspace of its own |
| `apps/*` | Programs with a window |
| `vendor/blood/` | Upstream's `ui`, `abi` and `verify` with our patch and their licences; also a workspace, for running their tests |
| `workspace.blood` | All of it together |
| `harness/` | The rest of the harness: cases, scenarios, the Rust oracle and `run` |
| `tools/blood` | Runs the toolchain. Checks x86-64/AVX2, Clang 19+, lld, and (outside `pkg/`) the Linux window dev packages; fetches Blood 0.0.19 and the 52 MB wgpu library into `~/.cache/zonda` (or `$ZONDA_BLOOD_CACHE`), repairs dangling links, and verifies wgpu via a size/mtime/inode stamp backed by full SHA-256 on fetch or mismatch |
| `tools/heavy` | Serialises memory-heavy commands across all worktrees and workers on a single fixed lock path (`/run/user/<uid>/zonda-heavy.lock`, falling back to `/tmp/zonda-heavy-<uid>.lock`) |

- Build an app from `blood/`: `tools/blood build hello.main -o out/hello`.
- Check and test pure code from `blood/pkg/`: `../tools/blood test`.
- Packages that call C or need `ui` don't go in `pkg/`.

## Rejected

- **A `.Git` dependency.** Blood refuses inline assembly in outside packages; #229's `#pragma comment(lib, ..)` patch does fix that, but the dependency then needs a pushed remote for our patch, or an absolute `file://` path.
- **A script that makes a patched Blood checkout.** Same code, but outside review and history, and each worktree needs the network and the patch step before it builds.
- **One workspace.** See the numbers above.
- **Leaving out ui's tests.** They add 0.2 to 0.5 s to a rebuild after an edit, and are how a host change gets checked.

## Consequences

- The repo gains 11 MB of vendored text. It is upstream's, so review `vendor-blood diff` instead.
- A bare `blood test` in `blood/` also runs ui's 1,300 tests. Name the package, or work in `pkg/`.
- Seven of ui's tests fail here with or without our patch; `vendor/README.md` lists each with its reason.
