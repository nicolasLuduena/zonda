# Verification

Per-repo verification policy read by `implement`, `implement-spec`, `code-review`, and `verify-*` skills. Machine-specific bindings (remote hosts and default agent models) live in gitignored `.agents/verification.local.md`; a worktree lacks it, so read it from the main checkout (the first path in `git worktree list`).

## Protected paths

Only a test-author commit (`test(<id>): freeze acceptance tests` or `test(<id>): amend frozen tests`) may change or delete these paths or this file. Anyone may add files under them.

- `tests/fixtures/**`
- `tests/snapshots/**`

## Threat model and adversarial checks

Read by the Adversarial subagent in `code-review`.

- **Strict layer firewall**: UI / windowing (`ui`, `kit`, `probe`) must NEVER be imported by pure domain packages under `pkg/`; marketing/Brand Kit concepts must NEVER leak into `pkg/doc` Core; enforce the downward package DAG (`docs/adr/0001-crate-dag-and-boundaries.md`): `time` → `doc` → `proto` → `engine`, `render`, `media`, `plugin` → `acp` → `daemon` → `UI`. The UI reaches the engine only through `zondad`.
- **Localhost daemon security**: `zondad` and its token-gated Zonda MCP server MUST bind strictly to loopback (`127.0.0.1` / `[::1]`), require a per-user `0600` bearer token (stored in `$XDG_RUNTIME_DIR` or `~/.config/zonda`), validate `Origin` and `Host` headers to block DNS rebinding and drive-by browser requests, and enforce canonical path-traversal guards on project open, Copy Doc access, and media import/export. Adversarial tests must verify that requests with a foreign `Origin`, invalid `Host`, missing/invalid token, or traversal path are rejected.
- **Safe untrusted parsing & bounds**: check size and depth limits before decoding or allocating from untrusted `zonda.json`, plugin manifests, `.wgsl` shaders, or media metadata; no panics or unchecked indexing on untrusted input; use `@std.Json(deny_unknown_fields)` on strict protocol/document structs.
- **Non-destructive media & exact time**: source media files must NEVER be mutated (path references—never hardlinks or symlinks—when reflinks are unavailable); timed edits must use exact rational/integer `pkg/time` ticks (never raw floats).
- **Generic BCP-47 i18n**: no hardcoded UI display strings or hardcoded two-language enums; all UI copy flows through Fluent (`.ftl`) catalogs in `pkg/i18n/locales/` (embedded via `pkg/i18n/gen_bundled.py`).

## Verification suites and execution tiers

Run heavy builds and large test runs via `tools/heavy` to serialize memory-intensive compiler invocations.

Before `pure-pkg-tests` and `app-tests`, run `tools/build-bin zondad.main -o out/zondad && tools/build-bin mock_acp.main -o out/zonda-mock-acp && tools/build-bin mock_media_tool.main -o out/zonda-mock-media-tool`, and set `ZONDA_DAEMON_BIN`, `ZONDA_MOCK_ACP_BIN`, and `ZONDA_MOCK_MEDIA_TOOL_BIN` to their absolute paths. Without them, some live tests fail and older ones print `"skipped"` and pass. `tools/ci-test <packages..>` sets all three and treats any `"skipped"` output as a failure.

Suites with tier `ci` run on GitHub for every pull request. Tests skipped on CPU-only CI are annotated with `@tag("gpu")` in their test files (and timing-sensitive tests run sequentially via `@tag("realtime")`); run `@tag("gpu")` tests locally.

| Suite | Command | Tier |
| --- | --- | --- |
| `pure-pkg-tests` | `(cd pkg && ../tools/heavy ../tools/blood test)` | `local`, `ci` |
| `pure-pkg-check-lint` | `(cd pkg && ../tools/heavy ../tools/blood check && ../tools/heavy ../tools/blood lint <pkg..>)` | `local`, `ci` |
| `app-tests` | `tools/heavy tools/blood test apps/render apps/text apps/media_import apps/mix apps/export apps/frames apps/player apps/zondad apps/zonda_cli apps/zonda_ui apps/mock_acp` | `local`, `ci` |
| `build-binaries` | `tools/build-bin zondad.main -o out/zondad && tools/build-bin zonda_ui.main -o out/zonda_ui && tools/build-bin zonda_cli.main -o out/zonda_cli` | `local`, `ci` |
| `daemon-soak` | `harness/soak/run check out/zondad` | `local`, `ci` |
| `ui-desk-smoke` | Headless Sway `tools/desk run <FLOW.desk> --app out/zonda_ui --project <DIR> --out <OUT>` | `local` |
| `tool-self-tests` | `tools/test-tools` | `local`, `ci` |
| `release-scripts` | `python3 scripts/test_release_changeset.py && packaging/linux/test-install` | `local`, `ci` |

### Frame-budget & render parity tolerances

- **120Hz frame-budget assertions (`0 frames > 8.33 ms`)**: Run on `local` reference GPU hardware (e.g., `tools/measure/bench --film 3`).
- **Render parity**:
  - **Same-process, same-format headless renders** (e.g., offscreen PNG export vs. golden): **exact** pixel equality.
  - **Cross-format or cross-process comparisons**: **max per-channel Δ ≤ 2/255** or **PSNR ≥ 45 dB**.
  - **Lossy codecs** (H.264 MP4, JPG, WebP): decoded frame comparison against golden within explicit codec-appropriate tolerances.
