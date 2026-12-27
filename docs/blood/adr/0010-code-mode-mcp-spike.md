# Blood ADR-0010: Code Mode for MCP tools (spike findings & decision)

- **Status:** Proposed (Spike — off by default)
- **Date:** 2026-12-27
- **Issue:** [#222](https://github.com/nicolasLuduena/zonda/issues/222)

## Context

Zonda's local MCP server (`apps/zondad/mcp/`) exposes **43 tools** (`pkg/data/tool_descriptors.json`),
costing **47,140 bytes** of compact JSON (**47,179 bytes** on the wire in `tools/list`, ~11,785–12,415
tokens at 3.8–4.0 chars/token) on every agent session before the user writes a single word. Multi-page
or multi-clip workflows ("fix the layout violations on every page and verify with a render") require
5–13 sequential tool calls and shuttle tens of kilobytes of intermediate document JSON through the
model's context window.

Issue #222 asked for a time-boxed spike to evaluate Code Mode — collapsing `tools/list` to a single
sandboxed `execute` tool with in-sandbox `search(query)` and typed `tools.<name>(args)` bindings —
and specifically to compare:

1. **PsychoScript (Blood port)** (`anomalyco/psychoscript` at pinned `dev` commit `bca03a8c46e9bd1bd741f105be14d3f07ee90fe3`), the JS/TS-subset VM used by OpenCode, and
2. **Upstream Blood `pkg/lua`** (`anomalyco/blood` at our exact pinned `v0.0.23` commit `f3fc22cb0beab5bef698feaf274a7d472deb61af`), a pure-Blood sandboxed Lua 5.1 VM (`caps: []`, zero FFI, zero `unsafe`).

## Decision & Recommendation: **WAIT** on default rollout; ship isolated `pkg/lua` spike behind `--code-mode` (off by default)

- **Recommendation on PsychoScript (Blood): WAIT.** Both known upstream bugs (#465 and #467) remain
  **open and live** on `dev` HEAD `bca03a8c`, producing silent memory corruption under GC and 17–19x
  wall-clock timeout bypasses in `JSON.stringify` / result conversion. Its Blood port is also 95,491
  lines (4.0 MB, +60 s cold build, +7.4 MB standalone binary) and still has open packaging/hardening
  PRs (#469, #521, #530).
- **Recommendation on Code Mode default rollout: WAIT** until two remaining product/security questions
  are resolved:
  1. **Permission granularity**: ACP asks for user approval per MCP tool call; collapsing read and
     mutating operations behind one `execute` tool means one approval covers arbitrary edits inside
     that script (see §5 below for the recommended two-tool `query` / `mutate` split or sub-call
     approval protocol).
  2. **Cross-model Lua vs JS reliability**: real task evals across Claude, Codex, DeepSeek, Kimi, and
     GLM comparing Lua 5.1 script generation accuracy against JS once PsychoScript stabilizes.
- **What ships now (off by default)**: a complete, hardened spike behind `--code-mode` /
  `ZONDA_CODE_MODE=1` (strictly off by default) built on:
  - Vendored upstream Blood `pkg/vendor/lua` (via `tools/vendor-libs`, 0 diff against pinned `v0.0.23`),
  - Pure `pkg/code_mode` (`zonda.code_mode`, `caps: []`, zero FFI): searchable allowlisted tool
    catalog, bounded incremental JSON <-> Lua conversion, and explicit step/depth/table/memory/tool-call/output/result caps,
  - Isolated subprocess helper (`zondad --code-mode-helper <pid>`) with empty environment, `/` cwd,
    `PR_SET_PDEATHSIG(SIGKILL)`, `PR_SET_NO_NEW_PRIVS`, `PR_SET_DUMPABLE(0)`, `RLIMIT_FSIZE=0`,
    `RLIMIT_CORE=0`, `RLIMIT_DATA=512 MiB`, `RLIMIT_CPU`, and a daemon-enforced wall-clock kill
    deadline,
  - Dedicated `CODE_MODE_WORKERS` pool outside `Edits` bridging each `tools.<name>(args)` call back
    through `/v1/mcp` via `OwnDoor` (zero edit-slot deadlock, full `.Agent` project scoping, full
    Turn Undo snapshot capture, and `zonda.redact` secret scrubbing).

## Questions Answered, with Measurements

### 1. Does the engine run our scripts correctly on a pinned commit, including #465 and #467?

We built and tested **both** engines on this repo's pinned Blood `0.0.23` (`#304e45c1`) toolchain:

| Dimension | PsychoScript (Blood) @ `bca03a8c` | Upstream Blood `pkg/lua` @ `f3fc22cb` |
| --- | --- | --- |
| Source size (non-test) | 95,491 LOC (4.0 MB) + `pkg/regex` | 8,809 LOC (292 KB), zero extra deps |
| Cold build time (`tools/blood`) | 60 s (`ps_cli.main`, 7.4 MB binary) | < 10 s (pure workspace package) |
| Capabilities / FFI | `caps: []` (core); PR #530 open for clean Git dep | `caps: []`, zero FFI, zero `unsafe`, already in `tools/vendor-libs` |
| Endless loop (`max_steps`) | Pass (`StepExceeded` in 3 ms) | Pass (`ErrorKind.Limit`, uncatchable by `pcall`) |
| Huge string (`max_mem_bytes`) | Pass (`MemoryLimitExceeded` in 11 ms) | Pass (`ErrorKind.Limit`, uncatchable by `pcall`) |
| Memory bomb (`max_mem_bytes`) | Pass (`MemoryLimitExceeded` in 168 ms) | Pass (`ErrorKind.Limit` on steps/tables/mem) |
| Deep recursion | Pass (`RangeError: Maximum call stack`) | Pass (`ErrorKind.Limit`) |
| **Bug #465 (`JSON.stringify` DAG)** | **FAIL**: `2^24` DAG ran **5,696 ms** (19x over `timeout_ms: 300`), ignored `max_steps` & `max_heap_bytes`, stopped only at JS max string length | **PASS**: `2^22` DAG stops immediately with `ErrorKind.Limit`; our incremental `lua_to_json` also aborts on `max_value_depth` and `max_result_bytes` byte-by-byte |
| **Bug #465b (`return` DAG + `max_result_bytes`)** | **FAIL**: `2^22` DAG ran **5,276 ms** (17.6x over `timeout_ms: 300`) and materialized **20,971,517 bytes** before checking the 65,536-byte cap | **PASS**: stopped immediately before allocating oversized JSON |
| **Bug #467 (GC frees live values)** | **FAIL (5/5 repros live on `bca03a8c`)**: `JSON.parse` reviver returned `{"i":5627,"s":"x5627"}` instead of `{"a":[1,2]}`; `concat` silently dropped `"a1"` (`"xb2"`); `new Map(gen())` threw spurious `TypeError`; object rest silently dropped property `b` (`{"c":2}`); `structuredClone` getter returned `{"a":5.1e-322}` | **N/A / PASS**: `pkg/lua` uses explicit arena allocation with quiescent `Vm.collect()` between runs and no mid-builtin unsafe sweeping |

**Takeaway**: PsychoScript's Blood port is NOT production-safe at `bca03a8c`. Bug #467 causes silent
data corruption in ordinary JS idioms (`JSON.parse` with reviver, object rest, string concat, `Map`),
and bug #465 bypasses `timeout_ms`, `max_steps`, and `max_heap_bytes` inside `JSON.stringify` and
result serialization. Upstream Blood `pkg/lua` has zero such failures, enforces SipHash-1-3 keyed
hashing and uncatchable `ErrorKind.Limit`, and already lives at our pinned Blood commit.

### 2. How many tokens do the tool schemas cost today, and how many with Code Mode?

Measured directly from `pkg/data/tool_descriptors.json` and live `POST /v1/mcp` `tools/list` replies
(using standard JSON tokenization ratio ~3.8–4.0 chars/token):

| Surface | Tool count | `tools/list` wire bytes | Est. tokens (~3.8–4.0 chars/tok) | Delta |
| --- | ---: | ---: | ---: | ---: |
| Standard MCP (`default`) | 43 | 47,179 B | ~11,795–12,415 | baseline |
| Code Mode (`--code-mode`) | 1 (`execute`) | 673 B | ~168–177 | **-98.6% (-70x smaller)** |

Top 5 largest standard schemas alone (`apply_shader_filter` 3,994 B, `apply_clip_transition` 3,000 B,
`inpaint_edit` 2,940 B, `audio_synth` 2,690 B, `import_media` 2,276 B) consume ~3,900 tokens upfront
even on static-layout tasks that never touch shaders or media generation.

### 3. Real task comparison: turns, tokens, and wall-clock time

Measured live against `out/zondad` (standard mode vs `--code-mode`, loopback HTTP, real text engine
and GPU renderer):

| Real task | Mode | MCP calls (LLM turns) | Upfront schema + wire payloads | Est. context tokens | Daemon wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| **Task 1**: Fix layout/safe-zone violations on all 5 pages of a carousel + re-verify + QA `render_frame` | Standard MCP | 13 calls (5–13 turns) | 47,179 B + 27,659 B = **74,838 B** | ~18,710–19,694 | 159.5 ms |
| | Code Mode | 1 call (1–2 turns) | 673 B + 2,253 B = **2,926 B** | ~732–770 (**-96.1%**) | 189.2 ms (+29.7 ms) |
| **Task 2**: Audit 10-page / 20-layer deck, strip `"DRAFT: "` from 10 titles in 1 tx, create snapshot | Standard MCP | 3 calls (3 turns) | 47,179 B + 45,487 B = **92,666 B** | ~23,167–24,386 | 17.7 ms |
| | Code Mode | 1 call (1–2 turns) | 673 B + 1,424 B = **2,097 B** | ~524–552 (**-97.7%**) | 56.8 ms (+39.1 ms) |
| **Task 3**: Single compact `inspect_project` summary (worst case for helper overhead) | Standard MCP | 1 call (1 turn) | 47,179 B + 2,101 B = **49,280 B** | ~12,320–12,968 | 1.3 ms |
| | Code Mode | 1 call (1 turn) | 673 B + 2,423 B = **3,096 B** | ~774–815 (**-93.7%**) | 52.7 ms (+51.4 ms) |

- **Turns & end-to-end latency**: Spawning the isolated helper adds ~30–50 ms of local OS overhead,
  which is negligible against eliminating 2–11 LLM inference round-trips (typically 2–4 s each, saving
  ~6–35 s of real wall-clock latency on multi-page tasks).
- **Context tokens**: Savings are **93.7–97.7%** across both simple and multi-step tasks because
  (a) 42 unused tool schemas never enter the prompt and (b) intermediate `inspect_project` /
  `inspect_layout_diagnostics` JSON stays inside the helper and only the concise final return value
  reaches the LLM.

### 4. Adversarial survival: endless loop, huge strings, memory bomb, helper crash, kill timeout

Verified both in pure `pkg/code_mode` unit tests and live against `out/zondad --code-mode`
(`apps/zondad/tests/code_mode_tests.blood`):

- **Endless loop** (`while true do end`, and wrapped in `pcall`): stopped by `max_steps` (500,000)
  with uncatchable `ErrorKind.Limit`; `zondad` returns `isError: true` and stays healthy.
- **Huge string bomb** (`s = s .. s` x 30): stopped by `max_mem_bytes` (16 MiB) with
  `ErrorKind.Limit`; `zondad` stays healthy.
- **Memory / table bomb** (100k nested tables): stopped by `max_tables` (16,384) / `max_mem_bytes` /
  `max_steps`; `zondad` stays healthy.
- **OS memory ceiling note**: Blood's runtime allocator maps initial virtual arenas that count
  against Linux `RLIMIT_DATA`. An initial 128 MiB cap tripped Blood's `arena_out_of_memory` trap
  during normal JSON parsing — which also empirically confirmed that an OOM-killed helper (exit 101)
  cannot crash `zondad` and cleanly yields `Code Mode helper terminated unexpectedly`. Raising
  `RLIMIT_DATA` to **512 MiB** gives normal scripts smooth headroom inside the 16 MiB VM heap cap
  while keeping an OS-level kill switch if any allocator bug ever escapes the VM cap.
- **Helper crash (`/bin/false`) & malformed stdout**: `zondad` detects unexpected EOF or strict
  `@std.Json(deny_unknown_fields)` decode failure, aborts/reaps the child process group via
  `std.sys.IoChild.abort`, and returns a clean MCP tool refusal.
- **Wall-clock kill timeout**: tested with a 30 s sleeping helper and `timeout_ms: 150`; `zondad`
  kills the entire helper process group (`own_group: true`) within milliseconds of the deadline and
  returns a timeout refusal.
- **Host escape**: helper runs with `env: []`, `cwd: "/"`, `PR_SET_PDEATHSIG(SIGKILL)`,
  `PR_SET_NO_NEW_PRIVS`, `PR_SET_DUMPABLE(0)`, `RLIMIT_FSIZE=0`, `RLIMIT_CORE=0`, `RLIMIT_CPU`, and
  a Blood capability row of `{ Parent, HelperRlimit, std.sys.Stdio }` (zero `Fs`, `Env`, `Net`, or
  `Process`). Inside Lua, `os`, `io`, `debug`, `package`, `loadfile`, `dofile`, and `require` are
  all `nil`.

### 5. How do permissions work?

Today in Zonda (`apps/zondad/chats/keeper.blood` + `pkg/acp/permission.blood`), ACP agents ask the
user for permission **per MCP tool call** (unless the user chose cautious auto-approve or the agent's
own mode allows it). Additionally, `zondad` enforces its own paid-cloud-job approval gate
(`ask_before_paid` in `apps/zondad/generate/paid.blood`).

With a single `execute` tool:
- **Risk**: One user click approving `execute` covers every `tools.<name>(...)` call made inside that
  script — including mutating transactions the user cannot easily audit from a minified script
  preview.
- **Spike mitigation**: The spike's explicit allowlist (`zonda.code_mode.is_allowed_tool`) excludes
  all irreversible / out-of-project / billed tools (`delete_project`, `create_project`,
  `open_project`, `switch_project`, `reload_plugins`, `export_start`, `import_media`, `relink_media`,
  `consolidate_media`, `transcribe_media`, `run_media_tool`, and all paid cloud media tools
  `generate_image`, `matte_segment`, `audio_synth`, `generate_sound_effect`, `video_gen`,
  `inpaint_edit`), as well as recursive `execute`. Every permitted mutating tool is project-scoped
  and fully reversible via Turn Undo.
- **Required before graduating out of experimental**: Split `execute` into two MCP tools —
  `query` (strictly read-only + `search`, safe to auto-approve) and `mutate` (allows project edits,
  prompts the user once per mutating script with an optional dry-run preview or clear mutating tool
  badge) — or keep paid/destructive tools as separate direct MCP tools outside Code Mode.

### 6. How does `execute` avoid deadlocking the per-project edit slot?

`apps/zondad/edit/ledger.blood` serializes `.Turn` MCP tools one at a time per project via
`Standing.working`. If `execute` ran on `edit_jobs`, its own `tools.inspect_project` or
`tools.dispatch_transaction` sub-calls would queue behind `execute` and deadlock forever.

In the spike:
- `tool_home("execute", "")` returns `ToolHome.CodeMode` (never `.Turn`).
- `Front.sorted` dispatches `Sorted.CodeMode` to a dedicated `CODE_MODE_WORKERS` (2) pool spawned
  outside `Edits` (`apps/zondad/main.blood:serve`, joined after `f.hang_up_all()` and the
  `!f.chats_ended` shutdown guard).
- Each bridged `tools.<name>(args)` call posts a normal JSON-RPC 2.0 `tools/call` to `/v1/mcp` over
  loopback via `OwnDoor.post(MCP_PATH, ..., job.agent)`.
- Each individual sub-call acquires and releases the project's `Standing` slot normally, so
  `execute` never holds the slot across script execution and other projects/clients stay unblocked.
  This is verified end-to-end in `live zondad --code-mode fixes multi-page layout issues in one turn
  without edit-slot deadlock` (9 bridged calls including `inspect_project`, 6x
  `inspect_layout_diagnostics`, `dispatch_transaction`, and `render_frame`).

### 7. Does Turn Undo revert the whole script, and is output still scrubbed of secrets?

- **Turn Undo: YES.** Because `OwnDoor.post` forwards the caller's exact `zonda-agent` session
  token (`AGENT_HEADER`), `Gate.check` and `Chats.caller` resolve the sub-call to the exact same
  `Caller.Agent { project, room }`. In `work_edits`, `rooms.note_before` + `rooms.note_changes`
  capture **one** `pre-turn` Time Travel Snapshot before the first mutating sub-call and keep it for
  the rest of the turn (`if t.snapshot != "" { return }`). Restoring the turn's single pre-turn
  snapshot cleanly reverts every `dispatch_transaction` made during the entire `execute` script
  (verified live end-to-end with `zonda-mock-acp` over `/v1/mcp` + `OwnDoor` + `/v1/chats/undo-turn`
  in `live zondad --code-mode enforces Agent scope and Turn Undo reverts all script edits`: rev 0 ->
  rev 1 -> rev 2 -> restored back to rev 0).
- **Secret scrubbing: YES.** `Front.sorted` snapshots `f.secret_cache.all_secrets()` into every
  `CodeModeJob`. The daemon bridge scrubs (a) every bridged tool result before it enters the helper
  pipe, and (b) the final `value_json`, `logs`, and `message` via `zonda.code_mode.scrub_outcome` /
  `zonda.redact.scrub_string` before writing the MCP HTTP response. Verified live against
  `POST /v1/secrets/set` in `live zondad --code-mode survives adversarial scripts, blocks host
  escape, and scrubs secrets`.

## Graduation Criteria (When to Revisit `WAIT` -> `GO`)

1. **Permission split**: split `execute` into read-only `query` + mutating `mutate` (or implement
   sub-call permission prompts) so users never blindly approve arbitrary edits under a generic tool.
2. **Model benchmark**: run real multi-page and timeline editing benchmarks across Claude, Codex,
   DeepSeek, Kimi, and GLM to measure first-try Lua script success rate vs JS.
3. **PsychoScript re-evaluation (optional)**: if Lua causes measurable model error rates on open
   models, re-benchmark PsychoScript's Blood port only after upstream merges fixes for #465
   (`JSON.stringify` / result serialization limits), #467/#469 (GC rooting across callbacks), #521
   (live limits & console bounds), and #530 (clean Git package consumption). The helper wire protocol
   (`HelperRunRequest` / `HelperMessage` / `HelperToolResult`) is completely engine-agnostic, so
   swapping the VM inside `code_mode_helper` requires zero changes to `zondad` or MCP clients.

## Rejected

- **Vendoring PsychoScript (Blood) today (`bca03a8c`)**: active GC memory corruption (#467),
  timeout/memory bypasses in `JSON.stringify` (#465), 10.8x more code (95.5k vs 8.8k LOC), and +60 s
  build weight.
- **Running scripts in-process inside `zondad`**: any VM bug, stack overflow, or native allocator
  trap (`arena_out_of_memory`) would crash the entire daemon and kill active UI sessions, exports,
  and chats. The separate helper subprocess keeps `zondad` fault-isolated with OS rlimits and an
  empty environment.
- **Running `execute` inside `Edits` (`.Turn`)**: immediately deadlocks when the script calls its
  first project tool.
