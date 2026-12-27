# ADR-0007: Self-Contained ACP Agent Runtime (Managed Node.js LTS + Native Binary Support)

- **Status:** Accepted
- **Date:** 2026-12-27

## Context

Zonda's workbench goal (`docs/design/workbench-spec.md`) is that someone who has never seen Zonda can open it, pick what to make, and connect their AI with one button. Today, however, `pkg/acp/managed.blood` installs all four supported ACP adapters (`claude-agent-acp`, `codex-acp`, `gemini-cli`, `@opencode/cli`) by invoking system `npm` from `PATH`.

When `npm` is missing—either because the user is on a clean Windows/macOS/Linux machine without Node.js (the expected case for non-developer creative studio users) or because Node lives under a version manager (`nvm`, `fnm`, `volta`, `mise`, `asdf`, Homebrew) absent from a GUI launcher's `PATH`—`zondad` returns `state: "npm_missing"` and the Connect flow stalls with:

> *This needs Node.js. Install it from nodejs.org, then try again.*

Live verification against the official ACP Registry (`https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`) and npm in December 2026 shows a split distribution landscape across the four adapters:

| Agent | Upstream distribution (Dec 2026) | Archive size | Needs Node.js to run? |
| --- | --- | --- | --- |
| **ChatGPT / Codex** (`@agentclientprotocol/codex-acp` 2.18.0) | JS package (`dist/index.js`) wrapping `@openai/codex`; **no standalone binary release** | npm pkg | **Yes** |
| **Gemini** (`@google/gemini-cli` 0.74.1) | Pure Node.js package; **no standalone binary release** | npm pkg | **Yes** |
| **Claude** (`@agentclientprotocol/claude-agent-acp` 0.120.1) | Standalone binary archives on GitHub Releases (Linux/macOS in ACP registry; Windows still `npx` in registry) + npm | 215–242 MB | No (Linux/macOS), Yes (npm fallback) |
| **OpenCode** (`opencode` 2.6.7) | Standalone binary archives on GitHub Releases + ACP registry (Linux, macOS, Windows) + npm | 108–125 MB | No |

Because ChatGPT (`codex-acp`) and Gemini (`gemini-cli`) genuinely require a Node.js runtime to execute today, supporting native binary downloads alone cannot make Zonda's agent connection self-contained.

Separately, consumer desktop apps (such as ChatGPT Desktop on Windows or Claude Desktop) store credentials in isolated app stores rather than the CLI/ACP auth paths (`~/.codex/auth.json`, Claude Code auth), and Zonda never reads third-party credentials (`docs/agents-connection.md`). Users still sign in once via the adapter's browser OAuth flow, which reuses their existing browser session and subscription.

## Decision

### 1. Zonda-Managed Private Node.js LTS Runtime

Zonda MUST NEVER require users to install Node.js or `npm` manually. Instead, Zonda owns and bootstraps a private, pinned **Node.js LTS** runtime used to install and execute JS-based ACP adapters (and reusable by future `npx`-based External MCP Servers from ADR-0005).

Runtime resolution order:

1. **Explicit override:** `ZONDA_NODE_BIN` / existing `npm_program` test override, or `ZONDA_AGENT_BINARY_PREFERENCE=system` for NixOS, air-gapped hosts, and tests.
2. **Bundled sibling runtime:** `<zondad_dir>/runtime/node` if shipped beside the daemon binary (allows future release installers to pre-bundle Node optionally with zero code changes).
3. **Managed private runtime:** `<agents_dir>/runtime/node/<pinned-lts>/`, downloaded automatically on demand the first time a JS-based agent needs installation or execution.

Bootstrap & security requirements:

- **Pinned SHA-256 verification:** The pinned Node.js LTS version and per-platform (`windows-x64`, `windows-arm64`, `linux-x64`, `linux-arm64`, `linux-x64-musl`, `darwin-arm64`, `darwin-x64`) archive URLs and SHA-256 digests are embedded in Zonda (no TOFU against unpinned remote checksums).
- **Layer purity (ADR-0001):** `pkg/acp` remains pure Blood with no C FFI. Archive downloading is injected as a narrow capability/seam from `apps/zondad` (reusing Zonda's TLS/HTTPS stack) so `pkg/acp` stays deterministic and offline-testable.
- **Safe, bounded extraction:** Archive extraction (`.zip` on Windows, `.tar.gz`/`.tar.xz` on Unix) enforces byte/entry count limits, rejects absolute paths, `..` traversal, and symlink escapes, and verifies executable containment with the same guarantees as `is_contained_executable` in `pkg/acp/managed.blood`.
- **Atomic staging & locking:** Downloads extract into `<agents_dir>/runtime/node/.staging-<ver>-<pid>` under an exclusive lock file (matching `take_install_lock`), run a `node --version` + `npm --version` smoke check, promote atomically into `<agents_dir>/runtime/node/<ver>/`, and clean up stale/abandoned staging folders.
- **Child process `PATH` propagation:** Every invocation of `npm install`, `npm view`, and every subsequent launch of a managed JS agent (status probe, sign-in, chat session) MUST prepend `<managed_node_bin>` to the child process's `PATH` (and/or invoke `[managed_node, entry.js, ...args]`) so `#!/usr/bin/env node` shims and Windows `.cmd` launchers work with zero system Node installed.
- **UX contract:** Bootstrapping the private runtime occurs transparently inside the existing "Get it ready" step (`POST /v1/chats/agent-install`). Normal users never encounter `NpmMissing` or `nodejs.org` instructions; offline/download failures surface through the standard `InstallFailed` retry flow with plain localized copy (`en` + `es` `.ftl`).

### 2. Native Standalone Binary Support (ACP Registry `binary` Distribution)

Extend `pkg/acp/managed.blood` to support downloading SHA-256-verified standalone binary archives directly (matching the ACP Registry `distribution.binary` schema) alongside npm packages:

- Enables zero-Node installation for standalone-binary agents (e.g., OpenCode across all platforms, and Codex/Gemini automatically if upstream adds native standalone binaries).
- Per-agent strategy remains explicit so Zonda can weigh download size vs. speed (e.g., `claude-agent-acp` standalone archives are ~215–242 MB per update vs. a shared ~35–60 MB Node LTS download).

### 3. Allowlisted User-Bin Discovery for Existing CLI Installs

When probing for already-installed agents on first run (`pkg/acp/profile.blood`), check a small fixed allowlist of standard per-user bin directories in addition to `PATH` (for example `~/.local/bin`, `~/.bun/bin`, `/opt/homebrew/bin` on Unix; `%USERPROFILE%\.local\bin`, `%APPDATA%\npm` on Windows)—**never** the current working directory or project folders—so GUI-launched Zonda detects CLIs a user already installed and signed into via their terminal.

## Alternatives Considered

### Managed Bun instead of Node.js LTS

Evaluated carefully and **rejected** as the primary managed runtime:

1. **Larger download than Node.js LTS:** Measured release archive sizes (Dec 2026) show Bun `v1.5.0` is **larger** than Node.js LTS across desktop targets:
   - Windows x64: `bun-windows-x64.zip` = **77.9 MB** vs. `node-v24.14.0-win-x64.zip` = **34.5 MB** / `node-v26.15.1-win-x64.zip` = **39.5 MB** (~2× smaller for Node).
   - Linux x64: `bun-linux-x64.zip` = **76.2 MB** vs. `node-v26.15.1-linux-x64.tar.xz` = **33.4 MB** (`.tar.gz` = **61.2 MB**).
   - macOS arm64: `bun-darwin-aarch64.zip` = **64.7 MB**.
2. **Upstream compatibility risks:** `@google/gemini-cli` explicitly targets Node.js ≥ 20 and has known Bun issues (`@lydell/node-pty` native bindings, OpenTelemetry ESM/CJS exports, Windows `#!/usr/bin/env -S` bin shims). `@agentclientprotocol/codex-acp` ships `#!/usr/bin/env node` and `@openai/codex` has hit `bunx` `posix_spawn ENOENT` regressions.
3. **Single runtime covers both install and execution:** Shipping Node.js LTS provides both `node` and `npm` in one smaller, 100% upstream-supported archive. Using Bun only for fast package installation while still needing Node to run Gemini/Codex reliably would double download and disk footprint.

### Always bundling Node.js inside every Zonda installer/build

Deferred rather than mandatory. Always embedding Node adds ~90–120 MB uncompressed to every build even for users who only use native agents or already have CLIs. On-demand download with `<zondad_dir>/runtime/node` sibling detection keeps base builds lean while letting release packaging pre-bundle Node later using the exact same runtime resolution path.

### Writing custom Blood adapters for Codex/Gemini (bypassing ACP)

Rejected. Even though `@openai/codex` is a Rust binary beneath `codex-acp`, maintaining custom adapters in Blood would tie Zonda to every upstream protocol and OAuth change, defeating why Zonda standardized on ACP (`docs/agents-connection.md`).

### Reusing ChatGPT Desktop / Claude Desktop local sessions

Rejected. Consumer desktop apps keep separate credential stores from CLI/ACP adapters, and reading third-party app credentials violates Zonda's zero-credential-handling boundary (`docs/agents-connection.md`).

## Consequences

- **Positive:**
  - Connecting ChatGPT, Claude, Gemini, or OpenCode works out of the box on clean Windows, macOS, and Linux machines with zero external prerequisites.
  - One shared ~35–60 MB Node LTS runtime covers all JS-based ACP adapters and unlocks self-contained `npx` External MCP Servers (ADR-0005).
  - Reuses existing atomic staging, file locking, containment checks, and ACP `initialize` smoke testing in `pkg/acp/managed.blood`.
- **Trade-offs:**
  - First install of a JS-based agent incurs a one-time ~35–60 MB Node LTS download.
  - Maintainers periodically bump the pinned Node.js LTS version and embedded SHA-256 table for security patches.
  - Safe bounded archive extraction (`.zip` / `.tar.gz`) must be maintained and tested across Linux, macOS, and Windows.
- **Verification invariants (`docs/agents/verification.md`):**
  - `pkg/acp` remains strictly pure Blood (no C FFI, no UI imports; ADR-0001).
  - SHA-256 digest mismatch, traversal entries (`..`), absolute paths, symlink escapes, or oversized archives MUST fail closed before promotion.
  - Child `PATH` injection MUST NOT include untrusted working/project directories.
  - All user-facing status/error copy flows through Fluent `.ftl` catalogs (`en` + `es`), never hardcoded strings.
