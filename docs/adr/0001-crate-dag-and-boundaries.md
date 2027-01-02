# ADR-0001: Fixed Downward Crate DAG, ACP/Plugin Boundaries, and First-Use Rune Patches

- **Status:** Accepted
- **Date:** 2026-12-15

## Context

Zonda combines a general-purpose document model (`zonda-doc`), an undoable command engine with SQLite Time Travel (`zonda-engine`), a single `wgpu` renderer (`zonda-render`), an `ffmpeg-next` media pipeline (`zonda-media`), a declarative plugin layer (`zonda-plugin`), an Agent Client Protocol integration (`zonda-acp`), a local control-plane daemon (`zondad`), and a 120Hz native desktop UI on `anomalyco/rune` (`zonda-ui`).

Early architectural drafts exposed four structural hazards:

1. **Viewport data starvation:** `zonda-ui` needs zero-copy in-process decoded frames (`zonda-media`) and a local read-only document mirror (`zonda-doc`) to hit 120Hz (`docs/spikes/p0-1-viewport-120hz.md`); streaming 120Hz frames over HTTP is non-viable.
2. **Misplaced `eval(doc, t)`:** Placing scene evaluation in `zonda-engine` forces `zonda-render` and `zonda-media` to depend on `zonda-engine` and SQLite, and creates an unnecessary build/delivery bottleneck.
3. **ACP and Plugin dependency cycles:** Letting `zonda-acp` call `zondad` or `zonda-engine` directly creates a cycle with `zondad -> zonda-acp`; letting `zonda-plugin` depend on `zonda-engine` violates the layer firewall. Moreover, ACP clients do not register arbitrary custom tools directly on external agents—they expose tools by passing MCP servers in `session/new`.
4. **Speculative Rune patches:** Landing all 5 `[patch.crates-io]` overrides from `anomalyco/rune` on empty crate shells causes Cargo unused-patch warnings or forces `rune`/`winit` compilation into pure Core PRs.

Additionally, earlier notes inconsistently listed ACP both as a plugin and as a core L5 crate.

## Decision

### 1. Fixed Downward Crate DAG (L0–L6)

Zonda enforces a strict acyclic downward dependency graph via Cargo workspace dependencies and `crates/zonda/tests/acceptance_workspace_architecture.rs` (Cargo metadata dependency-graph checks plus source scans):

| Layer | Crate | Allowed Internal Dependencies | Hard Prohibitions |
| --- | --- | --- | --- |
| **L0** | `zonda-time` | *(none)* | Nothing above L0 |
| **L1** | `zonda-doc` | `zonda-time` | No UI, Engine/SQLite, Render, Media, ACP, or marketing/Brand Kit concepts |
| **L2** | `zonda-engine` | `zonda-doc`, `zonda-time`, `zonda-proto` | No UI, Render, Media, Network, or ACP |
| **L3** | `zonda-render` | `zonda-doc`, `zonda-time` | No `rune`, `zonda-engine`/SQLite, `zondad`, or ACP |
| **L3** | `zonda-media` | `zonda-doc`, `zonda-time` | No `rune`, `zonda-engine`, or ACP |
| **L4** | `zonda-proto` | `zonda-doc`, `zonda-time` | No `zonda-engine` internals, no `rune` |
| **L4** | `zonda-plugin` | `zonda-proto`, `zonda-doc`, `zonda-time` | No `zonda-engine`, no `rune` |
| **L5** | `zonda-acp` | `zonda-proto`, `zonda-plugin` | No `zondad`, no `zonda-engine`, no `rune`, no renderer internals |
| **L5** | `zondad` | `zonda-engine`, `zonda-render`, `zonda-media`, `zonda-proto`, `zonda-plugin`, `zonda-acp`, `zonda-doc`, `zonda-time` | No `rune` |
| **L6** | `zonda-ui` | `rune`, `zonda-proto`, `zonda-render`, `zonda-media`, `zonda-doc` *(read-only mirror)*, `zonda-time` | Never `zonda-engine` (all mutations flow through `zondad` Commands) |

*(Note: `zonda-proto` is a pure command/diff schema crate depending only on `zonda-doc` and `zonda-time`, so `zonda-engine -> zonda-proto` remains strictly acyclic beneath L2–L6.)*

#### Standalone Blood Orchestrator Sub-DAG (`pkg/orch_*`, `#563`)

The pure-Blood standalone orchestrator lives under `pkg/` with its own strict downward sub-DAG below `zondad` and zero dependencies on Zonda document/engine/UI packages or C FFI:

| Package | Namespace | Allowed Internal Dependencies | Hard Prohibitions |
| --- | --- | --- | --- |
| `pkg/orch_core` | `orch.core` | *(none; stdlib only, zero `needs`)* | No `bsqlite`, no `Fs`/`Net`/`Clock`, no Zonda packages, no UI/FFI |
| `pkg/orch_store` | `orch.store` | `orch.core`, `bsqlite` (test: `verify`) | No `orch.runtime`, no Zonda packages, no UI/FFI |
| `pkg/orch_runtime` | `orch.runtime` | `orch.core`, `orch.store` | No `bsqlite` directly, no Zonda packages, no UI/FFI |

### 2. Pure `eval(doc, t)` in `zonda-doc`

Scene evaluation `eval(doc, t)` lives as a pure, deterministic function in `zonda-doc` (using `zonda-time`), producing an evaluated scene description consumed by `zonda-render`, `zonda-media`, and `zonda-ui`. Neither rendering nor media decoding depends on `zonda-engine` or SQLite.

### 3. `zonda-acp` as a Core L5 Crate with `AgentHost` Trait and Zonda MCP Server

- `zonda-acp` is a **core L5 crate**, not a plugin, because AI agent interoperability is a primary control-plane capability tightly coupled to session lifecycle, per-turn snapshots, and security enforcement.
- To prevent a `zondad <-> zonda-acp` cycle, `zonda-acp` defines an `AgentHost` trait (operations such as `dispatch(proto::Transaction)`, `render_frame(..)`, `inspect(..)`, `run_media_tool(..)`, `reload_plugins(..)`) implemented by `zondad`.
- `zondad` exposes a loopback-only, token-gated **Zonda MCP server** backed by `AgentHost` and passes its connection details to external ACP agents (Claude Code, Gemini CLI, Codex) via ACP `session/new` (`mcpServers`).

### 4. Declarative `zonda-plugin` Emitting `proto::Command`s

`zonda-plugin` never mutates `zonda-doc` or calls `zonda-engine`. Plugin actions (such as applying a Brand Kit or Platform Preset) return typed `proto::Command` values that `zondad` wraps into a `proto::Transaction` and dispatches through `zonda-engine`, guaranteeing uniform validation, undo/redo, and Time Travel history.

### 5. Rune 5-Patch Lockstep Landed at First Use

`anomalyco/rune` (rev `547d36fb660b41e4d3e3dddfcc7e88f242d079e7`, `rustc 1.99.1`) remains strictly isolated in `zonda-ui`. Its 5 `[patch.crates-io]` overrides (`wgpu`, `wgpu-hal`, `naga`, `winit`, `parley_engine`) must always stay pinned to the exact same rev as `rune`, but are added at **first use**:

- `wgpu`, `wgpu-hal`, and `naga` land with the first `zonda-render` slice (`A2`).
- `winit` and `parley_engine` land with the first `zonda-ui` slice (`U1`).

Crates themselves are introduced when first used rather than scaffolded up front as empty shells.

## Alternatives Considered

- **Send viewport frames from `zondad` to `zonda-ui` over IPC/HTTP:** Rejected; copying 1080p/4K frames across processes cannot sustain 120Hz zero-copy playback latency.
- **Keep `eval(doc, t)` in `zonda-engine`:** Rejected; forces `zonda-render` and `zonda-ui` to pull in SQLite and transaction machinery, blurring read vs. write boundaries.
- **Implement ACP as a plugin:** Rejected; ACP requires trusted host capabilities (MCP server binding, per-turn snapshots, loopback token security) that belong in the core control plane.
- **Register custom tools via non-standard ACP extensions:** Rejected; Claude Code, Gemini CLI, and Codex consume standard MCP servers passed in ACP `session/new`.

## Consequences

- **Positive:** Compile-time and Cargo metadata boundary-test guarantees prevent Rune leakage, engine leakage into UI/plugins, and circular dependencies. Static-image slices compile and run without Rune or FFmpeg.
- **Trade-off:** `zonda-ui` maintains a read-only `zonda-doc` mirror synchronized from `zondad` WebSocket diffs (addressed with monotonic revisions and resync in ADR-0002).
- **Verification invariants (`docs/agents/verification.md`):** Strict layer firewall enforced by Cargo + `acceptance_workspace_architecture`; zero `rune` imports outside `zonda-ui`; zero unused `[patch.crates-io]` warnings; PDD Kit / Verus formal proofs gated via `node .github/pdd-kit/trust-gate.mjs verus`.
