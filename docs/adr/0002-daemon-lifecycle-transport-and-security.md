# ADR-0002: Daemon Lifecycle, WebSocket State Sync, and Localhost Security

- **Status:** Accepted
- **Date:** 2026-12-15

## Context

`zondad` acts as Zonda's local control plane (serving `zonda-ui`, the `zonda` CLI, and the token-gated Zonda MCP server for ACP agents). Because `zondad` accepts Transaction dispatches, opens arbitrary project folders, triggers media imports/exports, and starts ACP agent sessions (agents that may hold shell access), leaving its lifecycle, transport sync, or localhost security unspecified creates two high-severity risks:

1. **Drive-by browser / DNS-rebinding attacks:** An unauthenticated localhost server without `Origin`/`Host` validation can be driven by any web page open in the user's browser, turning a visited website into remote command execution through ACP agents.
2. **State drift & startup fragility:** Ambiguity between WebSocket vs. SSE, missing diff ordering, or uncoordinated daemon startup causes `zonda-ui`'s read-only `zonda-doc` mirror to drift or fail when launching without a manually started daemon.

## Decision

### 1. Single-Instance-Per-User Lifecycle & Auto-Spawn

- `zondad` runs as a **single instance per OS user**.
- `zonda-ui` (and CLI commands requiring the daemon) first look for a live `zondad` via the runtime discovery file and verify it with an authenticated health probe.
- If no healthy daemon is running (missing file, dead PID, or failed probe), `zonda-ui` automatically spawns `zondad` as a detached local process and waits briefly for the discovery file and health check to come up.
- `zonda import` and `zonda snapshot` edit through a running `zondad`, but do not start one. Without it they edit the Project themselves. Every edit, from `zondad` too, is written under an exclusive lock on `.zonda/project.lock`, and is refused if `zonda.json` or the undo history on disk is no longer the one it was made on, so neither side can overwrite the other's edits. Copy Docs and transcripts are not compared: a change made to one of those files outside Zonda goes unnoticed until the Project is reloaded.
- `zondad` acquires a per-user lock file on startup and writes the discovery file atomically (temp file + rename) so concurrent launches converge on one instance without races.

### 2. Runtime Discovery File (`0600`)

`zondad` publishes its connection metadata to a per-user runtime file with strict permissions (parent directory `0700`, file `0600`):

- Default path: `$XDG_RUNTIME_DIR/zonda/daemon.json` (fallback: `~/.config/zonda/daemon.json` when `$XDG_RUNTIME_DIR` is unset).
- Overridable via environment variable / CLI flag for hermetic integration tests.
- Contains `{ "pid", "port", "token", "protocol_version" }`, where `token` is a fresh cryptographically random bearer secret (`>= 256` bits) generated per daemon boot.

### 3. Transport: Loopback HTTP + WebSocket with Monotonic Revisions

- `zondad` exposes a **loopback-only HTTP API + WebSocket event stream** (WebSocket is chosen over SSE because native `zonda-ui` benefits from a single full-duplex channel for command streaming, ACP step events, progress updates, and keepalives).
- Every committed `Transaction` increments a monotonic document `revision: u64`.
- WebSocket state diffs carry `(base_revision, revision, diff)`. When `zonda-ui` observes any revision gap (`base_revision != local_revision`) or reconnects after a drop, it immediately performs an authenticated HTTP full-state snapshot fetch to re-baseline its read-only `zonda-doc` mirror.

### 4. Localhost Security Controls

Every HTTP endpoint, WebSocket upgrade, and Zonda MCP server endpoint served by `zondad` MUST enforce:

1. **Loopback-only bind:** Bind exclusively to `127.0.0.1` (and optionally `[::1]`), never `0.0.0.0` or LAN interfaces.
2. **Mandatory bearer token:** Require `Authorization: Bearer <token>` (or dedicated auth header on WebSocket upgrade) matched in constant time against the `0600` runtime token; never accept unauthenticated requests and never log tokens.
3. **`Host` and `Origin` validation:** Allow only explicit loopback `Host` values (`127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`) and reject requests carrying any non-loopback or unexpected `Origin` header, blocking DNS rebinding and drive-by browser requests.
4. **Path-traversal guards:** Canonicalize all paths on project open, Copy Doc reads/writes, `zonda.json` access, and media import/export; reject `..` traversal escapes and ensure project-scoped file operations stay strictly within the target Project root (never mutating external source media).

## Alternatives Considered

- **Server-Sent Events (SSE) + separate HTTP POSTs:** Rejected; one-way streaming adds connection management complexity for bidirectional chat/cancellation and lacks WebSocket's uniform framing for native clients.
- **Unix domain sockets only:** Viable on Linux/macOS, but HTTP+WebSocket on loopback simplifies cross-platform tooling, CLI debugging, and standard Streamable HTTP MCP transport for external ACP agents.
- **Manual daemon startup only:** Rejected; desktop users expect clicking Zonda to open a working studio without running a background server manually.

## Consequences

- **Positive:** Zero-configuration desktop UX, deterministic UI mirror synchronization with guaranteed recovery on dropped messages, and strong defense against localhost drive-by and DNS-rebinding attacks.
- **Trade-off:** Clients must read the `0600` discovery file and attach the bearer token on every request; integration tests must supply an isolated runtime directory to avoid colliding with a developer's active daemon.
- **Verification invariants (`docs/agents/verification.md`):** Adversarial tests must confirm rejection of missing/invalid bearer tokens, foreign `Origin` headers, mismatched `Host` headers (DNS rebinding), and path-traversal inputs.
