# Verification

Per-repo verification policy read by `implement`, `implement-spec`, `implement-loop`, `code-review`, and `verify-*` skills. Machine-specific bindings (remote hosts, concurrency, and default agent models) live in gitignored `.agents/verification.local.md`; a worktree lacks it, so read it from the main checkout (the first path in `git worktree list`).

## Protected paths

Only a test-author commit (`test(<id>): freeze acceptance tests` or `test(<id>): amend frozen tests`) may change or delete these paths or this file. Anyone may add files under them.

- `tests/fixtures/**`
- `tests/snapshots/**`

## Pinned toolchain

Every agent must use the repo wrappers instead of `PATH` defaults:

- `blood`: `tools/blood` (pinned Blood `0.0.25`; auto-fetches toolchain, `wgpu-native`, and HarfBuzz into `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}`)
- `heavy`: `tools/heavy` (`../tools/heavy` from `pkg/`) — prefix all `blood build`, `blood test`, `blood check`, `blood lint`, and `ci-test` commands
- `build-bin`: `tools/build-bin ENTRY -o out/BIN` — build `zondad.main`, `mock_acp.main`, `mock_media_tool.main`, `zonda_ui.main`, and `zonda_cli.main` instead of raw `tools/blood build`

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
| `win-vm-verify` | Local Windows 11 QEMU/KVM VM `tools/win-vm verify-installer <SETUP.exe> --out <OUT>` (and `tools/win-vm exec --snapshot dev-build ...`) | `local` |
| `tool-self-tests` | `tools/test-tools` | `local`, `ci` |
| `release-scripts` | `python3 scripts/test_release_changeset.py && packaging/linux/test-install` | `local`, `ci` |

### Frame-budget & render parity tolerances

- **120Hz frame-budget assertions (`0 frames > 8.33 ms`)**: Run on `local` reference GPU hardware (e.g., `tools/measure/bench --film 3`).
- **Render parity**:
  - **Same-process, same-format headless renders** (e.g., offscreen PNG export vs. golden): **exact** pixel equality.
  - **Cross-format or cross-process comparisons**: **max per-channel Δ ≤ 2/255** or **PSNR ≥ 45 dB**.
  - **Lossy codecs** (H.264 MP4, JPG, WebP): decoded frame comparison against golden within explicit codec-appropriate tolerances.

### Local Windows 11 QEMU/KVM VM (`tools/win-vm`)

On machines with `/mnt/agent-land/zonda-win11` provisioned (overridable via `ZONDA_WIN_VM_DIR`), `tools/win-vm` manages an on-demand headless Windows 11 Pro QEMU/KVM + `swtpm` TPM 2.0 test VM that stays completely powered off (`qemu: stopped`, `swtpm: stopped`) whenever idle.

- **Snapshots (consistent disk + `OVMF_VARS.fd` + TPM state):**
  - `clean-user`: bare Windows 11 Pro with zero dev tools or extra `PATH` entries (no Python, LLVM, or Visual Studio). Strictly for verifying the real `Zonda-*-windows-x64-setup.exe` installer, `vc_redist.x64.exe`, delay-loaded DLLs, `System32`-only `PATH` execution, real `nodejs.org` managed Node download, FFmpeg MP4 export/probe, `zonda-ui.exe` headless smoke, and clean uninstall. Never mutate or re-save `clean-user` during normal test runs.
  - `dev-build`: Windows 11 Pro with Git, Python 3.12, LLVM (`clang`/`lld-link`/`llvm-dlltool`/`llvm-readobj`), Inno Setup 6, and VS 2022 Build Tools (`VCTools`) for fast local iteration on Windows C FFI, `pkg/https_client`, `pkg/acp`, `apps/zondad`, or `packaging/windows/` without waiting for GitHub Actions.
- **Core commands:**
  - `tools/win-vm status` — non-blocking check of QEMU/swtpm PIDs, exclusive host lock status, SSH readiness, and snapshots.
  - `tools/win-vm start [--wait] [--no-ipv6|--ipv6-blackhole]` / `tools/win-vm stop [--force]` — boot headless or shut down cleanly.
  - `tools/win-vm revert <clean-user|dev-build>` (alias for `tools/win-vm snapshot revert <name>`) and `tools/win-vm snapshot {list,save,revert,delete} [name]`.
  - `tools/win-vm exec --snapshot dev-build [--ipv6-blackhole] [--keep-running] -- <cmd...>` — reverts, boots, runs a command over SSH, and shuts down automatically on exit/error.
  - `tools/win-vm verify-installer <path-to-setup.exe> [--out <DIR>] [--ipv6-blackhole] [--expected-version X.Y.Z] [--expected-node-version X.Y.Z] [--vc-redist-sha256 <HEX>]` — reverts `clean-user`, stages the installer + `packaging/windows/smoke-installer.ps1` + `packaging/verify-installed-bundle.py` + a SHA-256-verified Windows embeddable Python zip extracted outside `PATH`, runs full installed-bundle E2E under `System32`-only `PATH`, collects `verify-installer.log`, `zonda-smoke-install.log`, `verify-report.json`, `zondad.{stdout,stderr}.log`, `ui-snap.png`, `ui-tree.json`, and VM `screen.png` into `--out`, and powers the VM off in `finally`.
  - `tools/win-vm screenshot <OUT.png>` / `tools/win-vm ssh <cmd...>` / `tools/win-vm scp [-r] <src> <dst>`.
- **Dual-stack broken-IPv6 fault mode (`--ipv6-blackhole`):** Available on `start`, `exec`, and `verify-installer`. Assigns a global-unicast RFC 3849 SLIRP prefix (`2001:db8:530::/64`) so Windows `getaddrinfo` ranks `AAAA` ahead of `A` while applying guest Windows Firewall outbound block rules on `2000::/3` (leaving `::1` loopback and UDP/53 DNS intact), deterministically reproducing dual-stack IPv6-to-IPv4 fallback locally.
- **Exclusive host lock:** All mutating/lifecycle subcommands acquire an exclusive `flock` lock at `/run/user/<uid>/zonda-win-vm.lock` (fallback `/tmp/zonda-win-vm-<uid>.lock`, overridable via `ZONDA_WIN_VM_LOCK_FILE` and `--lock-timeout` / `ZONDA_WIN_VM_LOCK_TIMEOUT`) so concurrent agents never collide booting or reverting the VM. `status` and `snapshot list` never block.
- **When to run:** Whenever modifying Windows/cross-platform-sensitive code (C FFI, `pkg/https_client`, `pkg/acp`, `packaging/windows/`, `apps/zondad` OS/process/socket/path code) or verifying a Windows RC installer on a host where `/mnt/agent-land/zonda-win11` is available. Always confirm `tools/win-vm status` shows `qemu: stopped` and `swtpm: stopped` afterward.

## PR state after review

Read by `implement-loop` once the independent `code-review` loop finishes clean.

- `pr-after-review`: `draft`
