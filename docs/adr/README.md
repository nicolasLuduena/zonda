# Architecture Decision Records (ADRs)

This directory holds system-wide Architecture Decision Records for Zonda (single-context layout; see `docs/agents/domain.md`).

## Index

| ADR | Title | Status | Summary |
| --- | --- | --- | --- |
| [0001](0001-crate-dag-and-boundaries.md) | Fixed Downward Crate DAG, ACP/Plugin Boundaries, and First-Use Rune Patches | Accepted | Enforces L0–L6 crate DAG, pure `eval(doc, t)` in `zonda-doc`, core L5 `zonda-acp` with `AgentHost` + Zonda MCP server, `zonda-plugin` returning `proto::Command`s, and Rune 5-patch lockstep at first use. |
| [0002](0002-daemon-lifecycle-transport-and-security.md) | Daemon Lifecycle, WebSocket State Sync, and Localhost Security | Accepted | Single-instance-per-user `zondad` auto-spawned by `zonda-ui`, `0600` runtime discovery file, loopback HTTP + WebSocket with monotonic `revision` & resync, and `Origin`/`Host`/token/path-traversal security. |
| [0003](0003-whisper-external-process-tool-plugin.md) | Whisper as an External-Process Tool Plugin | Accepted | Runs Whisper via a declarative external-process manifest (e.g. `whisper-cli`) emitting bounded JSON word timings; CI-mockable and keeps C++/GGML builds out of `zonda-plugin`. |
| [0004](0004-ffmpeg-packaging-and-licensing.md) | FFmpeg Packaging, CI Pinning, and H.264 Licensing Trade-Offs | Accepted | Uses `ffmpeg-next 9.1` isolated in `zonda-media`, pins/caches FFmpeg 9.x + `libclang` in CI, and gates public binary release on an explicit GPL vs. LGPL/OpenH264/HW-encoder choice. |
| [0005](0005-byo-media-tools-secrets-and-external-mcp.md) | Generalized BYO Media Tools, User Secret Store, and External MCP Passthrough | Accepted | Extends ADR-0003 `MediaTool` to local CLIs + declarative HTTPS/async-poll BYOK manifests, adds user-scoped `0600` secrets + `${env:KEY}` refs, and forwards user External MCP Servers in ACP `session/new`. |
| [0006](0006-ffmpeg-release-licensing.md) | Release Licensing — MIT Zonda with LGPL-Only Dynamic FFmpeg | Accepted | Licenses Zonda under MIT and ships all Linux, macOS, and Windows releases dynamically linked against LGPL-only FFmpeg (`h264_videotoolbox` / `h264_mf` + `libopenh264`, no GPL/nonfree), unlocking `FFMPEG_LICENCE_ADR`. |
| [0007](0007-self-contained-acp-agent-runtime.md) | Self-Contained ACP Agent Runtime (Managed Node.js LTS + Native Binary Support) | Accepted | Eliminates the system Node.js/npm prerequisite via a Zonda-managed SHA-256-verified Node.js LTS runtime (with sibling-bundle hook and child `PATH` propagation), optional ACP Registry native binary installs, and allowlisted user-bin discovery. |

## Naming & format

- Name files sequentially with a 4-digit prefix and kebab-case slug: `0001-short-decision-title.md`.
- Record the context, the decision, alternatives considered, and consequences (including invariants enforced in `docs/agents/verification.md`).
- Never silently contradict an accepted ADR; either follow it or propose a superseding ADR explicitly.
