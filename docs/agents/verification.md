# Verification

Per-repo verification policy read by `implement`, `implement-spec`, `code-review`, and `verify-*` skills. Machine-specific bindings (remote hosts and default agent models) live in gitignored `.agents/verification.local.md`; a worktree lacks it, so read it from the main checkout (the first path in `git worktree list`).

## Protected paths

Only a test-author commit (`test(<id>): freeze acceptance tests` or `test(<id>): amend frozen tests`) may change or delete these paths or this file. Anyone may add files under them. The test-author adds the tests and fixtures it creates or changes to this list.

Starter globs (test-author commits extend this list as acceptance tests and fixtures are frozen):

- `tests/fixtures/**`
- `tests/snapshots/**`

## Threat model and adversarial checks

Read by the Adversarial subagent in `code-review`.

- **Strict layer firewall**: `anomalyco/rune` must NEVER be imported outside `zonda-ui`; marketing/Brand Kit concepts must NEVER leak into `zonda-doc` Core; enforce the downward crate DAG via Cargo + `ael check`.
- **Safe untrusted parsing & bounds**: check size and depth limits before decoding or allocating from untrusted `.zonda` JSON, plugin manifests, `.wgsl` shaders, or media metadata; no panics, unwraps, or unchecked indexing on untrusted input.
- **Non-destructive media & exact time**: source media files must NEVER be mutated; timed edits must use exact rational/integer `zonda-time` ticks (never raw floats); match domain structs/enums exhaustively without dropping fields via `..`.
- **Generic BCP-47 i18n**: no hardcoded UI display strings or hardcoded two-language enums; all UI copy flows through Fluent (`.ftl`) catalogs.

## Verification suites and execution tiers

The one place suite commands live: `verify-<app>` points here and never copies them. Each suite runs where configured during development: `local` (in this checkout), `ci` (verified via CI on the PR), or `remote` (offloaded via `.agents/verification.local.md`).

| Suite | Command | Tier |
| --- | --- | --- |
| `unit-tests` | `cargo test --workspace` | `local` |
| `lint-and-types` | `cargo clippy --workspace --all-targets -- -D warnings` | `local` |
| `architecture-check` | `ael check` | `local` |
| `ui-headless-smoke` | `rune headless --snap/--tree check (warnings == [], 0 over-budget frames)` | `local` |
| `release-and-e2e` | `cargo test --workspace --release` *(CI full build & Campaign Pack export E2E)* | `ci` |
